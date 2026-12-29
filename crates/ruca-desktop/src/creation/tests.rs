use super::*;
use crate::{Form, Store, Tab, configure_style};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use ruca_workspace::lineage::CreationSource;
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub(super) fn git(path: &Path, args: &[&str]) -> io::Result<String> {
    let out = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=local@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub(super) fn fixture(root: &Path) -> io::Result<Desktop> {
    let path = root.join("repo");
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"])?;
    fs::write(path.join("notes"), "local content")?;
    git(&path, &["add", "notes"])?;
    git(&path, &["commit", "-qm", "Initial"])?;
    let store = Store::new(root.join("state"));
    store.add(&path)?;
    let mut app = Desktop::new(store)?;
    app.agents.clear();
    app.listings_stale = false;
    Ok(app)
}

fn asked(app: &Desktop, name: &str) -> NewWorktree {
    let task = crate::issues::workspaces::Task {
        url: "https://github.com/acme/app/issues/7".into(),
        review: None,
    };
    let chat = Composer::new(Provider::Codex, false, "Review before sending".into());
    let (opening, argv, title) = Opening::prepare(Some(chat), None, Some("codex"), vec![]);
    NewWorktree {
        opening,
        project: app.project.clone().unwrap(),
        source: Source {
            task: Some(task),
            ..Default::default()
        },
        branch: name.into(),
        path: None,
        base: None,
        argv,
        title,
        parent: None,
        sparse: None,
        note: "Task note".into(),
        name: "Review 7".into(),
        made_up: false,
        existing: false,
    }
}

pub(super) fn finish(app: &mut Desktop, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while app.creation.is_some() {
        app.finish_creation(ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn creation_saves_task_identity_notes_origin_and_board_lane_before_opening_a_chat() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let project = app.project.clone().unwrap();
    app.create_status = Some("in-progress".into());
    let request = asked(&app, "issue-7");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    assert!(app.session_starts.is_empty());
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    let w = made.workspace.clone();
    let details = app
        .store
        .workspace_details(&project, std::slice::from_ref(&w))?;
    assert_eq!(
        details[&w.path].creation.unwrap().source,
        CreationSource::Desktop
    );
    assert_eq!(details[&w.path].links.len(), 1);
    assert!(details[&w.path].links[0].selected);
    assert_eq!(details[&w.path].links[0].number, 7);
    let meta = &app.metadata[&w.path];
    assert_eq!(meta.status.as_deref(), Some("in-progress"));
    assert_eq!(meta.comment, "Task note");
    assert_eq!(meta.name.as_deref(), Some("Review 7"));
    app.open_created(&ctx, *made);
    assert!(app.error.is_none(), "{:?}", app.error);
    assert_eq!(app.workspace.as_ref(), Some(&w.path));
    let tabs = &app.benches[&w.path];
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("no draft")
    };
    assert_eq!(tabs.chat_drafts[id].composer(), "Review before sending");
    assert!(app.sessions.list()?.is_empty());
    assert!(app.sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn a_created_workspace_is_told_to_plugins_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let plugin = temp.path().join("plugin");
    fs::create_dir(&plugin)?;
    let manifest = serde_json::json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
        "id":"log","publisher":"acme","name":"Log","version":"1.0","main":"main.mjs",
        "capabilities":[{"kind":"workspace:read"},{"kind":"storage:own"}],
        "contributes":{"commands":[{"id":"read","title":"Read"}],
            "events":[{"on":"workspace.created"}]}});
    fs::write(plugin.join("orca-plugin.json"), manifest.to_string())?;
    let code = "export default o => {
        o.events.on('workspace.created', async made => {
            const seen = (await o.storage.get('seen')) || [];
            await o.storage.set('seen', [...seen, made.path]); });
        o.commands.register('read', async () => (await o.storage.get('seen')) || []); }";
    fs::write(plugin.join("main.mjs"), code)?;
    ruca_plugins::install_folder(&app.store, &plugin)?;
    let kind = Some(ruca_plugins::Kind::Worker);
    let now = ruca_plugins::status(&app.store, "acme.log", kind)?;
    let approval = now["approvalFingerprint"].as_str();
    ruca_plugins::manage(&app.store, "acme.log", kind, Some(true), approval)?;

    let ctx = egui::Context::default();
    let mut expected = Vec::new();
    for name in ["one", "two"] {
        let request = asked(&app, name);
        app.start_creation(&ctx, request);
        finish(&mut app, &ctx);
        let Some(Navigation::Created(made)) = app.next.take() else {
            panic!("{:?}", app.creation_error)
        };
        expected.push(serde_json::json!(made.workspace.path));
        let read = ruca_plugins::Action::Run {
            plugin: "acme.log".into(),
            command: "read".into(),
            args: "null".into(),
        };
        let seen = ruca_plugins::run(&app.store, read)?["value"].clone();
        assert_eq!(seen, serde_json::json!(expected));
    }
    Ok(())
}

#[test]
fn a_changed_checkout_refuses_to_launch_or_submit_queued_messages() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let original = app.workspace.clone();
    let mut request = asked(&app, "issue-7");
    request
        .opening
        .chat
        .as_mut()
        .unwrap()
        .queued
        .push("queued".into());
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("no launch")
    };
    git(
        &made.workspace.path,
        &["commit", "--allow-empty", "-qm", "New HEAD"],
    )?;
    app.open_created(&ctx, *made);
    assert!(app.error.as_deref().unwrap().contains("checkout changed"));
    assert_eq!(app.workspace, original);
    assert!(app.sessions.list()?.is_empty());
    assert!(app.sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_checkout_is_not_said_to_have_changed_while_its_disk_does_not_answer() -> io::Result<()> {
    use crate::reach::tests::{Away, quickly};
    let temp = tempfile::tempdir()?;
    let app = fixture(temp.path())?;
    let project = app.projects[0].clone();
    let workspace =
        app.store
            .create_worktree(&project, "topic", Some(&temp.path().join("topic")))?;
    let target = Target {
        store: app.store.clone(),
        project: project.clone(),
        workspace,
        checkout: None,
    };
    assert!(target.matches()?);
    let away = Away::new(&project.path)?;
    let refused = quickly(|| target.matches()).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
    away.end()
}

#[test]
fn a_workspace_of_a_forks_pull_request_follows_its_branch_or_says_why_not() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let head = git(&project.path, &["rev-parse", "HEAD"])?;
    let mut h = Harness::new(|ctx| toast::show(ctx, &mut None, false));
    let ctx = h.ctx.clone();
    let fork = crate::review::from_a_fork(&project.path, &head)?.unwrap();
    for (branch, fork) in [
        ("pr-7", Ok(fork)),
        (
            "closed",
            Err("Pull request team/app#7 was closed.".to_owned()),
        ),
    ] {
        let mut request = asked(&app, branch);
        request.source.fork = fork.into();
        app.start_creation(&ctx, request);
        finish(&mut app, &ctx);
        assert!(app.next.take().is_some(), "{:?}", app.creation_error);
    }
    let follows = ["for-each-ref", "--format=%(upstream:short)", "refs/heads"];
    assert_eq!(
        git(&project.path, &follows)?.trim(),
        "pr-7-ada/patch-1",
        "only the first"
    );
    h.run_steps(2);
    let told =
        "Its branch is not connected to the pull request’s: Pull request team/app#7 was closed.";
    h.get_by_label_contains(told);
    Ok(())
}

#[test]
fn refresh_uses_the_fetched_commit_and_no_remote_for_a_local_branch() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let upstream = temp.path().join("upstream");
    git(
        &project.path,
        &["clone", "-q", ".", upstream.to_str().unwrap()],
    )?;
    git(
        &project.path,
        &["remote", "add", "origin", upstream.to_str().unwrap()],
    )?;
    git(&project.path, &["fetch", "-q", "origin"])?;
    let old = git(&project.path, &["rev-parse", "origin/main"])?;
    git(
        &upstream,
        &["commit", "-q", "--allow-empty", "-m", "Remote change"],
    )?;
    let new = git(&upstream, &["rev-parse", "HEAD"])?;
    assert_ne!(old, new);
    let ctx = egui::Context::default();
    let mut request = asked(&app, "from-upstream");
    request.source.refresh = true;
    request.base = Some("refs/remotes/origin/main".into());
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    assert_eq!(made.workspace.head.as_ref(), Some(&new));
    assert_eq!(git(&made.workspace.path, &["rev-parse", "HEAD"])?, new);
    assert_eq!(git(&project.path, &["rev-parse", "HEAD"])?, old);
    fs::rename(&upstream, temp.path().join("offline"))?;
    let source = Source {
        refresh: true,
        ..Default::default()
    };
    assert_eq!(
        source.resolve(
            &app.store,
            &project,
            Some("origin/main"),
            false,
            &ctx,
            &Progress::default()
        )?,
        Some(new)
    );
    assert_eq!(
        source.resolve(
            &app.store,
            &project,
            Some("refs/heads/main"),
            false,
            &ctx,
            &Progress::default()
        )?,
        Some(old)
    );
    Ok(())
}

#[test]
fn keep_local_main_fetches_first_moves_a_checked_out_base_and_works_offline() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let repo = project.path.clone();
    let remote = temp.path().join("remote.git");
    git(
        &repo,
        &["clone", "-q", "--bare", ".", remote.to_str().unwrap()],
    )?;
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    )?;
    git(&repo, &["fetch", "-q", "origin"])?;
    let old = git(&repo, &["rev-parse", "main"])?;
    git(temp.path(), &["clone", "-q", "remote.git", "other"])?;
    let other = temp.path().join("other");
    let publish = |text: &str| -> io::Result<String> {
        fs::write(other.join("notes"), text)?;
        git(&other, &["commit", "-qam", text])?;
        git(&other, &["push", "-q", "origin", "main"])?;
        git(&other, &["rev-parse", "HEAD"])
    };
    let new = publish("newer")?;
    let mut h = Harness::new(|ctx| toast::show(ctx, &mut None, false));
    let ctx = h.ctx.clone();
    let create = |app: &mut Desktop, name: &str| {
        let mut request = asked(app, name);
        request.base = Some("origin/main".into());
        app.start_creation(&ctx, request);
        finish(app, &ctx);
        match app.next.take() {
            Some(Navigation::Created(made)) => made.workspace.head,
            _ => panic!("{:?}", app.creation_error),
        }
    };
    // Off, as it starts: nothing is fetched and nothing moves.
    assert_eq!(create(&mut app, "off"), Some(old.clone()));
    assert_eq!(
        git(&repo, &["rev-parse", "origin/main", "main"])?,
        format!("{old}\n{old}")
    );

    // On: the workspace starts from the fetched commit, and the checkout of `main` follows.
    app.settings.refresh_local_base = true;
    assert_eq!(create(&mut app, "on"), Some(new.clone()));
    let deadline = Instant::now() + Duration::from_secs(60);
    while git(&repo, &["rev-parse", "main"])? != new {
        assert!(Instant::now() < deadline, "main was not moved");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(repo.join("notes"))?, "newer");
    // A local base, and none at all, stay what they are.
    let local = Source::default();
    assert_eq!(
        local.resolve(&app.store, &project, None, true, &ctx, &Progress::default())?,
        None
    );

    // Offline: the workspace is made from the copy fetched earlier, and says so.
    publish("unseen")?;
    fs::rename(&remote, temp.path().join("away"))?;
    assert_eq!(create(&mut app, "offline"), Some(new));
    h.run_steps(3);
    h.get_by_label("Could not fetch the latest origin/main, so this workspace started from the copy fetched earlier and may be missing recent remote changes. There is no such repository, or you have no access to it. Check the address of the remote.");
    Ok(())
}

#[test]
fn unshallow_opens_a_terminal_in_the_repository_s_workspace_on_show() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let made = app.store.create_worktree(&project, "topic", None)?.path;
    app.workspace = Some(made.clone());
    // The failed launch supplies an inert record. Never run a real command.
    assert!(app.sessions.start(&made, &[], &made).is_err());
    let inert = app.sessions.list()?.remove(0).id;
    let ctx = egui::Context::default();
    let ask = |app: &mut Desktop| {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), inert));
        app.page = crate::Page::Settings;
        app.local_base.unshallow = Some((project.path.clone(), "origin".into()));
        app.unshallow(&ctx);
        app.unshallow(&ctx);
        assert_eq!(app.session_starts.len(), 1);
        app.session_starts.remove(0).workspace
    };
    assert_eq!(ask(&mut app), made);
    assert!(app.page == crate::Page::Workbench && app.next.is_none());
    // Another project is on show by then: the window goes to the repository's checkout.
    app.project = None;
    assert_eq!(ask(&mut app), project.path);
    assert!(
        matches!(&app.next, Some(Navigation::Open(at, path)) if *at == project && *path == project.path)
    );
    // Nothing starts in a bare repository's own folder.
    let mut rows = app.store.workspaces(&project, false)?;
    rows.retain(|w| !w.is_main);
    let listing = app.listings.entry(project.path.clone()).or_default();
    (listing.workspaces, listing.bare) = (rows, true);
    app.next = None;
    assert_eq!(ask(&mut app), made);
    assert!(matches!(&app.next, Some(Navigation::Open(_, path)) if *path == made));
    Ok(())
}

#[test]
fn no_worktree_and_no_folder_for_one_goes_into_a_bare_repository() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let folder = crate::provision::adding::tests::bare(temp.path())?;
    let project = app.store.add(&folder)?;
    let before = fs::read_dir(&folder)?.count();
    let ctx = egui::Context::default();
    app.project = Some(project.clone());
    // A relative workspace directory is a folder inside each checkout, and this one is none.
    app.settings.workspace_directory = ".ruca/trees".into();
    let request = asked(&app, "placed");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    let managed = app.store.retirement_root(&project)?;
    assert_eq!(made.workspace.path, managed.join("placed"));
    // The first worktree is the only thing Git adds there.
    assert_eq!(fs::read_dir(&folder)?.count(), before + 1);
    let mut request = asked(&app, "typed");
    request.path = crate::provision::typed_destination(&project, "trees/typed");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let refused = app.creation_error.take().unwrap();
    assert!(refused.contains("Type a whole path"), "{refused}");
    assert!(!folder.join("trees").exists());
    Ok(())
}

pub(super) fn preview(app: Desktop) -> Harness<'static, Desktop> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(840., 520.))
        .build_state(
            |ctx, app: &mut Desktop| {
                app.creation_panel(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
                app.dialog(ctx);
            },
            app,
        );
    configure_style(&h.ctx);
    h.run_steps(3);
    h
}

#[test]
fn an_explicit_cancel_after_the_files_are_written_keeps_them_and_skips_all_launches()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let mut request = asked(&app, "kept");
    let (tx, rx) = std::sync::mpsc::channel();
    let made = app.store.create_worktree(&request.project, "kept", None)?;
    let path = made.path.clone();
    let progress = Progress::default();
    progress.begin(Phase::CheckingOut, &ctx)?;
    progress.watching(&ctx, |watch| (watch.written)());
    request.opening.chat.as_mut().unwrap().text = "one".into();
    app.creation = Some(Creation {
        gone: vec![],
        project: request.project,
        branch: "kept".into(),
        progress,
        opening: request.opening,
        argv: vec![],
        title: None,
        result: job::Job::start(&ctx, move || {
            rx.recv().unwrap();
            Ok((made, None))
        }),
    });
    let mut h = preview(app);
    h.get_by_label("Queue message").click();
    h.run_steps(3);
    assert_eq!(
        h.state()
            .creation
            .as_ref()
            .unwrap()
            .opening
            .chat
            .as_ref()
            .unwrap()
            .queued,
        ["one"]
    );
    h.get_by_label("Cancel launch").click();
    h.run_steps(3);
    assert!(h.state().creation.as_ref().unwrap().progress.cancelled());
    tx.send(()).unwrap();
    finish(h.state_mut(), &ctx);
    let app = h.state();
    assert!(app.next.is_none() && app.session_starts.is_empty());
    assert!(app.workspaces.iter().any(|w| w.path == path));
    assert_eq!(fs::read_to_string(path.join("notes"))?, "local content");
    assert!(app.sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_cancelled_checkout_says_how_far_it_was_and_leaves_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let repo = &project.path;
    // Git waits for this file while it writes the others.
    let started = temp.path().join("started");
    let smudge = format!("touch '{}'; sleep 600", started.display());
    git(repo, &["config", "filter.slow.smudge", &smudge])?;
    git(repo, &["config", "checkout.workers", "1"])?;
    for i in 0..9 {
        fs::write(repo.join(format!("file{i}")), "text")?;
    }
    fs::write(repo.join("slow"), "text")?;
    fs::write(repo.join(".gitattributes"), "slow filter=slow\n")?;
    git(repo, &["add", "."])?;
    git(repo, &["commit", "-qm", "Slow"])?;
    let branches = git(repo, &["for-each-ref", "refs/heads"])?;
    let place = temp.path().join("made");
    let mut request = asked(&app, "topic");
    request.path = Some(place.clone());
    let ctx = egui::Context::default();
    app.start_creation(&ctx, request);
    let mut h = preview(app);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !started.exists() || h.query_by_label("Updating files 91% · topic").is_none() {
        assert!(Instant::now() < deadline, "{:?}", h.state().creation_error);
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    // As the list is read whenever another workspace is opened.
    let app = h.state_mut();
    app.workspaces = app.store.workspaces(&project, false)?;
    app.rows_stale = false;
    assert_eq!(app.workspaces.len(), 2);
    h.get_by_label("Cancel creation").click();
    h.run_steps(3);
    let app = h.state_mut();
    if let Some(job) = &app.creation {
        assert!(job.progress.cancelled());
    }
    let ctx = egui::Context::default();
    finish(app, &ctx);
    assert_eq!(app.creation_error, None);
    assert!(app.next.is_none() && !place.exists());
    assert!(toast::said(&ctx)[0].contains("Workspace creation cancelled"));
    assert_eq!(git(repo, &["for-each-ref", "refs/heads"])?, branches);
    assert_eq!(app.store.workspaces(&project, false)?.len(), 1);
    assert!(app.rows_stale, "it would stay in the list");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_checkout_whose_workspace_was_opened_meanwhile_is_kept() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let repo = &project.path;
    let (started, go) = (temp.path().join("started"), temp.path().join("go"));
    let smudge = format!(
        "touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done; cat",
        started.display(),
        go.display()
    );
    git(repo, &["config", "filter.slow.smudge", &smudge])?;
    fs::write(repo.join("slow"), "text")?;
    fs::write(repo.join(".gitattributes"), "slow filter=slow\n")?;
    git(repo, &["add", "."])?;
    git(repo, &["commit", "-qm", "Slow"])?;
    let request = asked(&app, "topic");
    app.start_creation(&egui::Context::default(), request);
    let mut h = preview(app);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !started.exists() {
        assert!(Instant::now() < deadline, "{:?}", h.state().creation_error);
        std::thread::sleep(Duration::from_millis(5));
    }
    // As the list is read whenever another workspace is opened.
    let app = h.state_mut();
    app.workspaces = app.store.workspaces(&project, false)?;
    app.select_workspace(repo.clone());
    h.run_steps(2);
    h.get_by_label("Cancel creation");
    let app = h.state_mut();
    let mut rows = app.workspaces.iter();
    let topic = rows.find(|w| w.branch.as_deref() == Some("topic")).unwrap();
    let topic = topic.path.clone();
    app.select_workspace(topic.clone());
    fs::write(topic.join("mine"), "work")?;
    h.run_steps(2);
    h.get_by_label("Cancel launch").click();
    h.run_steps(3);
    fs::write(go, "")?;
    let ctx = egui::Context::default();
    finish(h.state_mut(), &ctx);
    assert_eq!(h.state().creation_error, None);
    assert_eq!(fs::read_to_string(topic.join("mine"))?, "work");
    assert_eq!(fs::read_to_string(topic.join("slow"))?, "text");
    assert!(toast::said(&ctx)[0].contains("Workspace kept without launching"));
    Ok(())
}

#[test]
fn a_window_asked_to_close_lets_git_finish_a_checkout_but_not_a_fetch() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let request = asked(&app, "kept");
    let (tx, rx) = std::sync::mpsc::channel();
    let made = app.store.create_worktree(&request.project, "kept", None)?;
    let progress = Progress::default();
    progress.begin(Phase::Fetching, &ctx)?;
    app.creation = Some(Creation {
        gone: vec![],
        project: request.project,
        branch: "kept".into(),
        progress: progress.clone(),
        opening: request.opening,
        argv: vec![],
        title: None,
        result: job::Job::start(&ctx, move || {
            rx.recv().unwrap();
            Ok((made, None))
        }),
    });
    app.next = Some(Navigation::Close);
    assert!(!app.finishes_checkout(&ctx, false) && !progress.cancelled());
    progress.begin(Phase::CheckingOut, &ctx)?;
    app.finish_navigation(&ctx);
    assert!(app.creation.is_some() && progress.cancelled());
    assert!(matches!(app.next, Some(Navigation::Close)));
    // A second request does not wait for a hook that never ends.
    assert!(!app.finishes_checkout(&ctx, true));
    tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.finishes_checkout(&ctx, false) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.creation.is_none() && app.session_starts.is_empty());
    assert!(matches!(app.next, Some(Navigation::Close)));
    Ok(())
}

#[test]
fn a_workspace_goes_into_a_directory_that_is_not_there_yet() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    app.settings.workspace_directory = temp.path().join("workspaces").display().to_string();
    let ctx = egui::Context::default();
    let request = asked(&app, "topic");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    assert_eq!(app.creation_error, None);
    assert!(temp.path().join("workspaces/repo/topic/notes").exists());

    // The project's own folder comes before it, and a typed destination before both.
    let project = app.project.clone().unwrap();
    let own = temp.path().join("own");
    app.store.set_worktree_folder(&project.path, Some(&own))?;
    // Nothing opens what was made, which the next one waits for.
    app.next = None;
    let request = asked(&app, "second");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    assert_eq!(app.creation_error, None);
    assert!(own.join("repo/second/notes").exists());
    app.next = None;
    let mut request = asked(&app, "third");
    request.path = Some(temp.path().join("typed"));
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    assert_eq!(app.creation_error, None);
    assert!(temp.path().join("typed/notes").exists());
    Ok(())
}

#[test]
fn a_failed_checkout_reopens_the_draft_on_a_short_screen_without_replaying_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    app.open_worktree_form();
    app.last_draft = app.form.clone();
    let ctx = egui::Context::default();
    let mut request = asked(&app, "main");
    request.opening.chat.as_mut().unwrap().queued = vec!["waiting".into()];
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    assert!(app.creation_error.is_some());
    let mut h = preview(app);
    h.get_by_label("Review and retry").click();
    h.run_steps(4);
    let Some(Form::Worktree { prompt, .. }) = &h.state().form else {
        panic!("missing restored draft")
    };
    assert_eq!(prompt, "waiting\n\nReview before sending");
    let create = h.get_by_label("Create").rect();
    assert!(create.top() > 0. && create.bottom() < 520.);
    assert!(h.state().creation.is_none() && h.state().session_starts.is_empty());
    Ok(())
}

#[test]
fn chosen_comments_are_let_go_once_a_workspace_opened_with_their_prompt() -> io::Result<()> {
    use crate::pulls::{chosen, taken};
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    // The first name is taken. The second workspace opens without an agent, the third with an
    // emptied prompt, the fourth with a chat, and the last with a terminal that has yet to start.
    for (name, with, text, left) in [
        ("main", Some("codex"), "Fix it", 1),
        ("shell", None, "Fix it", 1),
        ("emptied", Some("codex"), " ", 1),
        ("chat", Some("codex"), "Fix it", 0),
        ("terminal", Some("codex"), "Fix it", 1),
    ] {
        app.open_worktree_form();
        let Some(Form::Worktree {
            source,
            agent,
            prompt,
            ..
        }) = &mut app.form
        else {
            panic!("missing form")
        };
        (source.taken, *agent, *prompt) = (Some(taken(&ctx)), with, text.into());
        app.last_draft = app.form.clone();
        let mut request = asked(&app, name);
        request.opening.chat.as_mut().unwrap().text = text.into();
        if name == "terminal" {
            (request.opening, request.argv) = (Opening::default(), vec!["codex".into()]);
            // No agent is run here: there is no such session.
            let nothing = ruca_sessions::Uuid::new_v4();
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), nothing));
        }
        app.start_creation(&ctx, request);
        assert_eq!(chosen(&ctx), 1, "{name}");
        finish(&mut app, &ctx);
        if let Some(Navigation::Created(made)) = app.next.take() {
            app.open_created(&ctx, *made);
            assert_eq!(app.error, None);
        }
        assert_eq!(chosen(&ctx), left, "{name}");
    }
    assert!(app.session_starts[0].taken.is_some());
    Ok(())
}

#[test]
fn what_to_do_about_a_worktree_that_is_not_there_can_be_read_and_copied() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let project = app.project.clone().unwrap();
    let place = temp.path().canonicalize()?.join("place");
    app.store.create_worktree(&project, "away", Some(&place))?;
    fs::remove_dir_all(&place)?;
    app.open_worktree_form();
    app.last_draft = app.form.take();
    let mut request = asked(&app, "topic");
    request.path = Some(place);
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let mut h = preview(app);
    let text = h.get_by_label_contains("git worktree remove").rect();
    assert!(text.height() > 40. && text.width() < 840., "{text:?}");
    // The buttons are still there.
    h.get_by_label("Review and retry").click();
    h.run_steps(4);
    assert!(h.state().form.is_some());
    Ok(())
}

#[test]
fn a_workspace_for_a_pull_request_shows_its_checks_unless_the_branch_has_one() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let project = app.project.clone().unwrap();
    let origin = "https://github.com/acme/app.git";
    git(&project.path, &["remote", "add", "origin", origin])?;
    git(&project.path, &["branch", "owned"])?;
    let reviews = ruca_workspace::github::sidebar::Reviews {
        repo: Some("acme/app".into()),
        open: vec![ruca_workspace::github::PullRequest {
            number: 8,
            title: "Its own".into(),
            head_ref_name: "owned".into(),
            base_ref_name: "main".into(),
            is_draft: false,
        }],
        ..Default::default()
    };
    app.listings.entry(project.path.clone()).or_default().pulls = reviews.into();
    for (branch, existing, shown) in [("pr-7", false, Some(7)), ("owned", true, None)] {
        let mut request = asked(&app, branch);
        request.existing = existing;
        request.source.task.as_mut().unwrap().url = "https://github.com/acme/app/pull/7".into();
        app.start_creation(&ctx, request);
        finish(&mut app, &ctx);
        let Some(Navigation::Created(made)) = app.next.take() else {
            panic!("{:?}", app.creation_error)
        };
        let path = made.workspace.path;
        assert_eq!(app.store.references(&project.path, &path)?.len(), 1);
        let linked = app.pull_link(&path).and_then(|link| link.linked(None));
        assert_eq!(linked, shown, "{branch}");
    }
    Ok(())
}

#[test]
fn opting_out_of_a_link_does_not_discard_the_source_or_create_a_reference() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let app = fixture(temp.path())?;
    let mut request = asked(&app, "unlinked");
    request.source.skip_link = true;
    let w = app
        .store
        .create_worktree(&request.project, &request.branch, None)?;
    request
        .source
        .link(&app.store, &request.project, &w, None, true)?;
    assert!(request.source.task.is_some());
    assert!(
        app.store
            .references(&request.project.path, &w.path)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn cancelling_unsaved_changes_keeps_the_editor_and_a_non_running_chat_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let old = app.workspace.clone();
    let editor = app.explorer.as_mut().unwrap();
    editor.preview("notes".into())?;
    editor.documents[editor.active].text = "unsaved in old workspace".into();
    let ctx = egui::Context::default();
    let mut request = asked(&app, "cancel-at-editor");
    request.opening.chat.as_mut().unwrap().queued = vec!["one".into(), "two".into()];
    app.open_worktree_form();
    app.last_draft = app.form.clone();
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(created)) = &app.next else {
        panic!("missing checkout")
    };
    let path = created.workspace.path.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(860., 560.))
        .build_state(
            |ctx, app: &mut Desktop| {
                egui::CentralPanel::default().show(ctx, |_| {});
                app.finish_navigation(ctx);
            },
            app,
        );
    configure_style(&h.ctx);
    h.run_steps(4);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    let app = h.state_mut();
    assert_eq!(app.workspace, old);
    assert!(app.has_edits());
    assert!(app.next.is_none() && app.session_starts.is_empty());
    assert_eq!(fs::read_to_string(path.join("notes"))?, "local content");
    let editor = app.explorer.as_mut().unwrap();
    assert_eq!(
        editor.documents[editor.active].text,
        "unsaved in old workspace"
    );
    editor.documents[editor.active].discard();
    app.select_workspace(path.clone());
    let tabs = &app.benches[&path];
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("missing unsent text")
    };
    let chat = &tabs.chat_drafts[id];
    assert_eq!(chat.composer(), "one\n\ntwo\n\nReview before sending");
    assert!(!chat.submitting());
    assert!(app.sessions.list()?.is_empty());
    assert!(app.sessions.chats()?.list()?.is_empty());
    Ok(())
}

#[test]
fn changing_project_keeps_manual_choices_and_returns_imported_text_only_to_its_owner()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut app = fixture(tmp.path())?;
    let first = app.project.clone().unwrap();
    let other = tmp.path().join("other");
    fs::create_dir(&other)?;
    git(&other, &["init", "-q", "-b", "main"])?;
    let other = app.store.add(&other)?;
    app.open_worktree_form();
    app.create_status = Some("in-progress".into());
    let Some(Form::Worktree {
        prompt,
        full_access,
        source,
        ..
    }) = &mut app.form
    else {
        panic!("missing form")
    };
    *prompt = "My manual prompt".into();
    *full_access = false;
    source.chat = Some(true);
    app.switch_worktree_project(other.clone());
    assert_eq!(app.create_status.as_deref(), Some("in-progress"));
    let Some(Form::Worktree {
        prompt,
        full_access,
        from_issue,
        branch,
        source,
        ..
    }) = &mut app.form
    else {
        panic!("missing form")
    };
    assert_eq!(prompt, "My manual prompt");
    assert!(!*full_access && !*from_issue && source.chat == Some(true));
    *prompt = "Proposal from the other project".into();
    *branch = "issue-92".into();
    *from_issue = true;
    source.task = Some(crate::issues::workspaces::Task {
        url: "https://github.com/acme/other/issues/92".into(),
        review: None,
    });
    source.taken = Some(crate::pulls::taken(&egui::Context::default()));
    app.switch_worktree_project(first);
    let Some(Form::Worktree {
        prompt,
        full_access,
        from_issue,
        source,
        ..
    }) = &app.form
    else {
        panic!("missing original draft")
    };
    assert_eq!(prompt, "My manual prompt");
    assert!(source.task.is_none() && source.taken.is_none());
    assert!(!*from_issue && !*full_access);
    app.switch_worktree_project(other);
    let Some(Form::Worktree {
        prompt,
        full_access,
        from_issue,
        branch,
        source,
        ..
    }) = &app.form
    else {
        panic!("missing task draft")
    };
    assert_eq!(prompt, "Proposal from the other project");
    assert_eq!(branch, "issue-92");
    assert!(source.task.is_some() && source.taken.is_some());
    assert!(*from_issue && !*full_access);
    assert!(app.sessions.list()?.is_empty());
    Ok(())
}

#[test]
fn files_dropped_on_the_dialog_are_written_on_the_prompt_or_note_as_references() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let app = fixture(temp.path())?;
    let repo = app.project.clone().unwrap().path;
    let outside = temp.path().join("two words.txt");
    fs::write(&outside, "")?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.state_mut().open_worktree_form();
    h.run_steps(4);
    let drop = |h: &mut Harness<'_, Desktop>, path: &Path| {
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(path.to_owned()),
            ..Default::default()
        });
        h.run_steps(3);
        let Some(Form::Worktree { prompt, note, .. }) = &h.state().form else {
            panic!("no dialog")
        };
        (prompt.clone(), note.clone())
    };
    // No field for them is on show.
    if let Some(Form::Worktree { agent, .. }) = &mut h.state_mut().form {
        *agent = None;
    }
    h.run_steps(2);
    assert_eq!(drop(&mut h, &outside), Default::default());
    h.get_by_label("Advanced").click();
    h.run_steps(4);
    h.get_by_label("More options").click();
    h.run_steps(6);
    let (_, note) = drop(&mut h, &repo.join("notes"));
    assert_eq!(note, "@notes ");
    if let Some(Form::Worktree { agent, source, .. }) = &mut h.state_mut().form {
        *agent = Some("codex");
        source.chat = Some(true);
    }
    h.run_steps(6);
    let outside_reference = format!("@\"{}\" ", crate::slash_path(&outside));
    // The pointer stands on neither field, so the prompt takes them.
    let (prompt, note) = drop(&mut h, &outside);
    assert_eq!(
        (prompt.as_str(), note.as_str()),
        (&*outside_reference, "@notes ")
    );
    let at = h
        .get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Note")
        .rect()
        .center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
    let (prompt, note) = drop(&mut h, &outside);
    assert_eq!(prompt, outside_reference);
    assert_eq!(note, format!("@notes {outside_reference}"));
    // A name that hides text is refused, and nothing is added.
    let (_, unchanged) = drop(&mut h, &temp.path().join("a\u{202e}b.txt"));
    assert_eq!(unchanged, note);
    Ok(())
}

#[test]
fn a_file_dropped_without_a_pointer_reaches_the_waiting_message() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let mut request = asked(&app, "waiting");
    request.opening.chat.as_mut().unwrap().text = "Read".into();
    let (_held, wait) = std::sync::mpsc::channel::<()>();
    let file = request.project.path.join("notes");
    app.creation = Some(Creation {
        gone: vec![],
        project: request.project,
        branch: "waiting".into(),
        progress: Progress::default(),
        opening: request.opening,
        argv: vec![],
        title: None,
        result: job::Job::start(&ctx, move || {
            let _ = wait.recv();
            Err(io::Error::other("ended"))
        }),
    });
    let mut h = preview(app);
    let drop = |h: &mut Harness<'_, Desktop>| {
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(file.clone()),
            ..Default::default()
        });
        h.run_steps(2);
        let job = h.state().creation.as_ref().unwrap();
        job.opening.chat.as_ref().unwrap().text.clone()
    };
    assert_eq!(h.ctx.pointer_latest_pos(), None);
    let asked = crate::unsent::tests::asked;
    assert_eq!(asked(&h), ["New workspace: waiting"]);
    assert_eq!(drop(&mut h), "Read @notes ");
    // On the panel beside the field, and then below the panel, where it is not meant.
    let at = h.get_by_label("Queue message").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    assert_eq!(drop(&mut h), "Read @notes @notes ");
    let below = egui::pos2(400., 500.);
    h.input_mut().events.push(egui::Event::PointerMoved(below));
    h.run_steps(1);
    assert_eq!(drop(&mut h), "Read @notes @notes ");
    Ok(())
}

#[test]
fn a_new_workspace_does_not_take_the_tabs_of_one_deleted_outside_ruca() -> io::Result<()> {
    use crate::state::{SavedTab, SavedTabs};
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let request = asked(&app, "issue-7");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    let path = made.workspace.path.clone();
    let strip = SavedTabs {
        tabs: vec![SavedTab::File("notes".into())],
        ..Default::default()
    };
    let key = path.to_str().unwrap().to_owned();
    app.saved.workspaces.insert(key, strip);
    app.open_created(&ctx, *made);
    assert_eq!(app.workspace.as_ref(), Some(&path));
    let old = |tab: &Tab| matches!(tab, Tab::File(_));
    assert!(!app.benches[&path].list.iter().any(old));
    // Nor those still open in this window.
    let repo = app.project.clone().unwrap().path;
    app.benches
        .get_mut(&path)
        .unwrap()
        .reveal(Tab::File("notes".into()));
    // On Windows a read of the opened workspace that still runs holds the folder.
    let until = Instant::now() + Duration::from_secs(30);
    while path.exists() {
        let removed = fs::remove_dir_all(&path);
        assert!(Instant::now() < until, "{removed:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    git(&repo, &["worktree", "prune"])?;
    git(&repo, &["branch", "-D", "issue-7"])?;
    let request = asked(&app, "issue-7");
    app.start_creation(&ctx, request);
    finish(&mut app, &ctx);
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    assert_eq!(made.workspace.path, path);
    app.open_created(&ctx, *made);
    assert!(!app.benches[&path].list.iter().any(old));
    Ok(())
}

#[test]
fn a_late_branch_search_is_not_shown_for_the_text_typed_since() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    git(&project.path, &["branch", "topic-real"])?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.state_mut().open_worktree_form();
    h.run_steps(2);
    let (answer, waits) = std::sync::mpsc::channel::<()>();
    let late = crate::job::Job::start(&h.ctx, move || {
        let _ = waits.recv();
        Ok(vec!["other-late".to_owned()])
    });
    h.state_mut().base_search = Some((project.path, "other".into(), late));
    let Some(crate::Form::Worktree { base, .. }) = &mut h.state_mut().form else {
        panic!("no form")
    };
    *base = "topic".into();
    // The form goes on while the search does.
    h.run_steps(3);
    assert!(h.query_by_label("topic-real").is_none());
    answer.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.query_by_label("topic-real").is_none() {
        assert!(h.query_by_label("other-late").is_none());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_new_workspace_waits_once_for_a_disk_with_many_open_ones() -> io::Result<()> {
    use crate::reach::tests::{Away, profile, quickly};
    quickly(|| {
        let temp = tempfile::tempdir()?;
        let mut app = fixture(temp.path())?;
        let shares = tempfile::tempdir()?;
        let names = ["a", "b", "c"];
        profile(shares.path(), &names, "a")?;
        let mut away = vec![];
        for name in names {
            away.push(Away::new(&shares.path().join(name))?);
            app.benches
                .insert(shares.path().join(name), Default::default());
        }
        let request = asked(&app, "beside");
        let ctx = egui::Context::default();
        app.start_creation(&ctx, request);
        let silent = names.map(|name| ruca_workspace::reach::silent(&shares.path().join(name)));
        assert_eq!(silent.into_iter().filter(|silent| *silent).count(), 1);
        assert!(app.creation.as_ref().unwrap().gone.is_empty());
        away.into_iter().try_for_each(Away::end)?;
        finish(&mut app, &ctx);
        Ok(())
    })
}

#[test]
fn the_form_of_a_workspace_is_asked_about_and_comes_back_if_ruca_stays() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    #[cfg(target_os = "macos")]
    {
        app.window_close = crate::lifecycle::WindowClose::Exit;
    }
    app.open_worktree_form();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    let asked = crate::unsent::tests::asked;
    let form = |h: &mut Harness<'_, Desktop>, words: &str, by_ruca: &str| {
        let Some(Form::Worktree {
            name,
            prompt,
            source,
            ..
        }) = &mut h.state_mut().form
        else {
            panic!("the form is gone")
        };
        *name = "Parser".into();
        *prompt = words.into();
        source.began = by_ruca.into();
    };
    assert!(asked(&h).is_empty());
    form(&mut h, "Work on issue 7", "Work on issue 7");
    assert!(asked(&h).is_empty(), "nobody wrote it");
    form(
        &mut h,
        "Work on issue 7, first the tests",
        "Work on issue 7",
    );
    assert_eq!(asked(&h), ["New workspace: Parser"]);

    for answer in ["Cancel", "Quit Anyway"] {
        assert!(crate::unsent::tests::close(&mut h));
        h.run_steps(3);
        assert!(h.state().form.is_none());
        h.get_by_label_contains("New workspace: Parser");
        h.get_by_label(answer).click();
        h.run_steps(3);
        if answer == "Cancel" {
            let Some(Form::Worktree { prompt, .. }) = &h.state().form else {
                panic!("the form did not come back")
            };
            assert_eq!(prompt, "Work on issue 7, first the tests");
        }
    }
    assert!(h.state().next.is_none(), "it goes on to the end");
    Ok(())
}

/// A server at this address takes the call of a Git and never answers.
#[cfg(unix)]
fn silent(project: &Path) -> io::Result<std::net::TcpListener> {
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = format!("git://{}/app", server.local_addr()?);
    git(project, &["remote", "add", "origin", &address])?;
    git(project, &["update-ref", "refs/remotes/origin/main", "main"])?;
    Ok(server)
}

#[cfg(unix)]
#[test]
fn a_fetch_that_hears_nothing_lets_others_go_first_and_ends_on_cancel() -> io::Result<()> {
    use std::io::Read;
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let project = app.project.clone().unwrap();
    let server = silent(&project.path)?;
    let ctx = egui::Context::default();
    let branches = || git(&project.path, &["branch", "--format=%(refname:short)"]);
    let mut request = asked(&app, "waits");
    request.source.refresh = true;
    request.base = Some("refs/remotes/origin/main".into());
    app.open_worktree_form_with_shell(Some(project.clone()), false);
    let Some(Form::Worktree { prompt, .. }) = &mut app.form else {
        panic!("no dialog")
    };
    *prompt = "Kept for a retry".into();
    app.last_draft = app.form.take();
    app.start_creation(&ctx, request);
    let mut call = server.accept()?.0;

    // Another one is made meanwhile, and does not open over the dialog for a third.
    app.open_worktree_form_with_shell(Some(project.clone()), false);
    assert!(app.form.is_some());
    app.set_creation_aside();
    app.last_draft = app.form.take();
    let request = asked(&app, "goes");
    app.start_creation(&ctx, request);
    assert_eq!(app.creations().count(), 2);
    app.open_worktree_form_with_shell(Some(project.clone()), false);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !app.creations().any(|job| job.progress.checkout().is_some()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    app.finish_creation(&ctx);
    assert!(app.next.is_none() && app.creations().count() == 2);
    app.form = None;
    while app.next.is_none() {
        app.finish_creation(&ctx);
        assert!(Instant::now() < deadline, "{:?}", app.creation_error);
        std::thread::sleep(Duration::from_millis(5));
    }
    let Some(Navigation::Created(made)) = app.next.take() else {
        panic!("{:?}", app.creation_error)
    };
    assert_eq!(made.workspace.branch.as_deref(), Some("goes"));
    app.last_draft = None;

    // The first is back in front with what was typed for it.
    app.finish_creation(&ctx);
    let job = app.creation.as_ref().unwrap();
    assert!(job.branch == "waits" && app.creations_aside.is_empty());
    assert!(matches!(&app.last_draft,
        Some(Form::Worktree { prompt, .. }) if prompt == "Kept for a retry"));
    assert_eq!(branches()?, "goes\nmain");
    let mut h = preview(app);
    let cancelled = Instant::now();
    h.get_by_label("Cancel creation").click();
    h.run_steps(3);
    let ctx = egui::Context::default();
    finish(h.state_mut(), &ctx);
    assert!(cancelled.elapsed() < Duration::from_secs(30));
    let app = h.state();
    assert!(app.creation_error.is_none() && app.next.is_none());
    assert_eq!(toast::said(&ctx)[0], "Workspace creation cancelled");
    // Git is gone, and left nothing.
    call.set_read_timeout(Some(Duration::from_secs(60)))?;
    call.read_to_end(&mut vec![])?;
    assert_eq!(branches()?, "goes\nmain");
    assert_eq!(app.store.workspaces(&project, false)?.len(), 2);
    let profile = app.store.profile_dir();
    use ruca_workspace::index::activity::mutation_in_flight;
    // A child that another test is spawning can share the lock for a moment.
    let deadline = Instant::now() + Duration::from_secs(60);
    while mutation_in_flight(profile, &project.path)? {
        assert!(Instant::now() < deadline, "the fetch is still on record");
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn one_that_ended_goes_before_one_that_waits_and_no_draft_is_lost() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let project = app.project.clone().unwrap();
    let draft = |app: &mut Desktop, text: &str| {
        app.open_worktree_form_with_shell(Some(project.clone()), false);
        if let Some(Form::Worktree { prompt, .. }) = &mut app.form {
            *prompt = text.into();
        }
        app.form.take()
    };
    let said = |app: &Desktop| match &app.last_draft {
        Some(Form::Worktree { prompt, .. }) => prompt.clone(),
        _ => String::new(),
    };
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let job = |branch: &str, result| Creation {
        gone: vec![],
        project: project.clone(),
        branch: branch.into(),
        progress: Progress::default(),
        opening: Opening::default(),
        argv: vec![],
        title: None,
        result,
    };
    // Two that failed wait behind one that hears nothing.
    let waits = job::Job::start(&ctx, move || {
        let _ = told.recv();
        Err(io::Error::other("late"))
    });
    for name in ["one", "two"] {
        let failed = job::Job::start(&ctx, move || Err(io::Error::other(name)));
        app.set_creation_aside();
        app.last_draft = draft(&mut app, name);
        app.creation = Some(job(name, failed));
    }
    app.set_creation_aside();
    app.last_draft = draft(&mut app, "waits");
    app.creation = Some(job("waits", waits));
    let deadline = Instant::now() + Duration::from_secs(60);
    // Either of them can end first.
    let mut ended = vec![];
    for _ in 0..2 {
        while app.creation_error.is_none() {
            app.finish_creation(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let name = app.creation_error.clone().unwrap();
        assert_eq!(said(&app), name);
        // Until the user has dealt with it, nothing takes its place.
        app.finish_creation(&ctx);
        assert_eq!(said(&app), name);
        app.creation_error = None;
        app.last_draft = None;
        ended.push(name);
    }
    ended.sort();
    assert_eq!(ended, ["one", "two"]);
    app.finish_creation(&ctx);
    assert_eq!(said(&app), "waits");
    tell.send(()).unwrap();
    finish(&mut app, &ctx);
    assert_eq!(app.creation_error.as_deref(), Some("late"));
    Ok(())
}

#[test]
fn each_of_several_has_its_own_cancel_and_the_one_in_front_comes_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut app = fixture(temp.path())?;
    let ctx = egui::Context::default();
    let project = app.project.clone().unwrap();
    let mut ends = vec![];
    for branch in ["behind", "ends", "front"] {
        let (tell, told) = std::sync::mpsc::channel::<()>();
        ends.push(tell);
        app.set_creation_aside();
        app.creation = Some(Creation {
            gone: vec![],
            project: project.clone(),
            branch: branch.into(),
            progress: Progress::default(),
            opening: Opening::default(),
            argv: vec![],
            title: None,
            result: job::Job::start(&ctx, move || {
                let _ = told.recv();
                Err(io::Error::other("no luck"))
            }),
        });
    }
    ends[1].send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while app.creation_error.is_none() {
        app.finish_creation(&ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    app.creation_error = None;
    app.finish_creation(&ctx);
    let branches: Vec<_> = app.creations().map(|job| job.branch.as_str()).collect();
    assert_eq!(branches, ["front", "behind"]);

    let mut h = preview(app);
    h.get_by_label("Cancel creation · front");
    h.get_by_label("Cancel creation · behind").click();
    h.run_steps(2);
    let app = h.state();
    let cancelled: Vec<_> = app
        .creations()
        .map(|job| job.progress.cancelled())
        .collect();
    assert_eq!(cancelled, [false, true]);
    Ok(())
}
