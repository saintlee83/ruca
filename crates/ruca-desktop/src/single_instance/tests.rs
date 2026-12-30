use super::*;
use ruca_sessions::desktop::REQUESTS;
use std::{
    process::{Command, Stdio},
    sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

const SHORT: Duration = Duration::from_millis(300);
/// For a launch that a window on a busy machine answers.
const LONG: Duration = Duration::from_secs(60);

fn owned(claim: Claim) -> Option<Instance> {
    match claim {
        Claim::Owner(instance) => Some(*instance),
        Claim::HandedOver => None,
        Claim::Unguarded(e) => panic!("{e}"),
    }
}

fn owner(profile: &Path) -> io::Result<Instance> {
    Ok(owned(claim(profile, None, SHORT, false)?).expect("the profile is free"))
}

fn waiting(profile: &Path) -> usize {
    fs::read_dir(profile.join(REQUESTS))
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|e| e == "json"))
        .count()
}

/// Have the window wait for requests as on a system that never tells of a new file.
fn listen_untold(h: &mut egui_kittest::Harness<'_, Desktop>, profile: &Path) -> io::Result<()> {
    let mut instance = owner(profile)?;
    instance.listen(&h.ctx);
    instance.watch = None;
    h.state_mut().instance = Some(instance);
    Ok(())
}

/// Answer until `launch` has ended, as the window does on each wake.
fn answer<T>(instance: &mut Instance, launch: thread::JoinHandle<T>) -> (bool, T) {
    let mut asked = false;
    while !launch.is_finished() {
        asked |= instance.accept();
        thread::sleep(Duration::from_millis(5));
    }
    (asked, launch.join().unwrap())
}

#[test]
fn a_silent_owner_is_reported_and_its_lock_ends_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (one, two) = (root.path().join("one"), root.path().join("two"));
    let first = owner(&one)?;
    let error = claim(&one, None, SHORT, false)
        .err()
        .expect("nobody answered");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(waiting(&one), 0, "a late answer must not follow the error");
    // Another profile has its own window.
    let _other = owner(&two)?;
    // A launch that waits, as a restarted window does, takes over.
    let folder = root.path().join("folder");
    let (profile, open) = (one.clone(), Open::Path(folder.clone()));
    let next = thread::spawn(move || claim(&profile, Some(&open), ANSWER_LIMIT, false));
    while waiting(&one) == 0 {
        thread::sleep(Duration::from_millis(5));
    }
    drop(first);
    let next = owned(next.join().unwrap()?).expect("the owner left");
    // The launch opens its folder itself, once.
    assert!(next.opening.is_empty());
    assert_eq!(waiting(&one), 0);
    Ok(())
}

#[test]
fn a_killed_owner_does_not_block_the_next_start() -> io::Result<()> {
    const PROFILE: &str = "RUCA_TEST_INSTANCE_PROFILE";
    if let Some(profile) = std::env::var_os(PROFILE) {
        let _held = owner(Path::new(&profile))?;
        fs::write(Path::new(&profile).join("held"), "")?;
        thread::sleep(Duration::from_secs(60));
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let name = "single_instance::tests::a_killed_owner_does_not_block_the_next_start";
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", name])
        .env(PROFILE, &profile)
        .stdout(Stdio::null())
        .spawn()?;
    let until = Instant::now() + Duration::from_secs(30);
    while !profile.join("held").exists() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    let refused = claim(&profile, None, SHORT, false).is_err();
    child.kill()?;
    child.wait()?;
    assert!(refused, "the child held the profile");
    assert!(owned(claim(&profile, None, ANSWER_LIMIT, false)?).is_some());
    Ok(())
}

#[test]
fn simultaneous_starts_end_with_one_owner() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for round in 0..10 {
        let profile = root.path().join(round.to_string());
        let gate = Barrier::new(4);
        let served = AtomicUsize::new(0);
        let owners = thread::scope(|scope| {
            let start = || {
                gate.wait();
                let claim = claim(&profile, None, ANSWER_LIMIT, false).unwrap();
                let Some(mut instance) = owned(claim) else {
                    served.fetch_add(1, Ordering::Relaxed);
                    return 0;
                };
                // Stay until every other launch has ended, or one would rightly take over.
                let until = Instant::now() + ANSWER_LIMIT;
                while served.load(Ordering::Relaxed) < 3 && Instant::now() < until {
                    instance.accept();
                    thread::sleep(Duration::from_millis(5));
                }
                1
            };
            let starts: Vec<_> = (0..4).map(|_| scope.spawn(start)).collect();
            starts.into_iter().map(|s| s.join().unwrap()).sum::<i32>()
        });
        assert_eq!(owners, 1);
    }
    Ok(())
}

/// Windows refuses to look at a file that is just being removed, here a folder without access does.
#[cfg(unix)]
#[test]
fn a_launch_that_cannot_look_at_its_request_for_a_moment_waits() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let mut first = owner(&profile)?;
    let next = {
        let profile = profile.clone();
        thread::spawn(move || claim(&profile, None, ANSWER_LIMIT, false))
    };
    while waiting(&profile) == 0 {
        thread::sleep(Duration::from_millis(5));
    }
    let requests = profile.join(REQUESTS);
    fs::set_permissions(&requests, fs::Permissions::from_mode(0o000))?;
    thread::sleep(Duration::from_millis(200));
    let waits = !next.is_finished();
    fs::set_permissions(&requests, fs::Permissions::from_mode(0o700))?;
    assert!(waits, "the launch gave up");
    let (_, claim) = answer(&mut first, next);
    assert!(owned(claim?).is_none());
    Ok(())
}

#[test]
fn only_a_small_well_formed_and_recent_request_is_accepted() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let mut first = owner(&profile)?;
    let requests = profile.join(REQUESTS);
    let huge = format!("{{\"open\":null}}{}", " ".repeat(REQUEST_LIMIT as usize));
    for bad in [
        "",
        "{",
        "[]",
        r#"{"open":"relative"}"#,
        r#"{"open":null,"run":"x"}"#,
        r#"{"open":{"bot":{"bot":"x","chat":null}}}"#,
        r#"{"open":{"bot":{"bot":"67e55044-10b1-426f-9247-bb680e5fe0c8","chat":null,"send":"x"}}}"#,
        &huge,
    ] {
        fs::write(requests.join("bad.json"), bad)?;
        assert!(!first.accept(), "{:.40}", bad);
        assert_eq!(waiting(&profile), 0);
    }
    // Left by a launch that was killed long ago.
    let old = send(&requests, None)?;
    fs::File::options()
        .write(true)
        .open(&old)?
        .set_modified(std::time::SystemTime::now() - 3 * ANSWER_LIMIT)?;
    assert!(!first.accept());
    assert!(!old.exists());
    assert!(first.opening.is_empty());
    let long = Open::Path(root.path().join("x".repeat(REQUEST_LIMIT as usize)));
    assert!(claim(&profile, Some(&long), SHORT, false).is_err());
    assert_eq!(waiting(&profile), 0);
    Ok(())
}

#[test]
fn a_later_launch_raises_the_window_and_opens_its_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    listen_untold(&mut h, &profile)?;
    h.state_mut().page = Page::Settings;
    let folder = ruca_workspace::canonical_path(root.path())?.join("second");
    fs::create_dir(&folder)?;
    let open = Open::Path(folder.clone());
    let launch = thread::spawn(move || claim(&profile, Some(&open), LONG, false));
    // The window finds the request itself: `accept` is not called directly here.
    let mut raised = false;
    while !launch.is_finished() {
        h.run_steps(1);
        let commands = &h.output().viewport_output[&egui::ViewportId::ROOT].commands;
        raised |= commands.contains(&egui::ViewportCommand::Focus)
            && commands.contains(&egui::ViewportCommand::Minimized(false));
        thread::sleep(Duration::from_millis(5));
    }
    assert!(owned(launch.join().unwrap()?).is_none());
    assert!(raised);
    h.run_steps(2);
    while h.state().busy() {
        thread::sleep(Duration::from_millis(5));
        h.step();
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    assert_eq!(h.state().page, Page::Workbench);
    Ok(())
}

#[test]
fn a_launch_opens_its_own_folder_also_without_a_guard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let folder = ruca_workspace::canonical_path(root.path())?.join("second");
    fs::create_dir(&folder)?;
    assert!(h.state().instance.is_none());
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_launched(&ctx, Open::Path(folder.clone()));
    h.run_steps(3);
    while h.state().busy() {
        thread::sleep(Duration::from_millis(5));
        h.step();
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    Ok(())
}

#[test]
fn a_closing_window_leaves_the_request_for_the_next_owner() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    h.state_mut().instance = Some(owner(&profile)?);
    send(&profile.join(REQUESTS), None)?;
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(1);
    assert_eq!(waiting(&profile), 1);
    h.run_steps(1);
    assert_eq!(waiting(&profile), 0);
    Ok(())
}

#[test]
fn a_folder_in_a_linked_worktree_opens_that_worktree() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let base = ruca_workspace::canonical_path(root.path())?;
    let git = |directory: &str, args: &[&str]| {
        let done = Command::new("git")
            .current_dir(base.join(directory))
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output();
        assert!(done.is_ok_and(|out| out.status.success()), "git {args:?}");
    };
    git("", &["init", "-q", "-b", "main", "main"]);
    git("main", &["commit", "-q", "--allow-empty", "-m", "init"]);
    git("main", &["worktree", "add", "-q", "../linked"]);
    fs::create_dir(base.join("linked/deep"))?;
    let mut app = Desktop::new(crate::Store::new(base.join("profile")))?;
    let ctx = eframe::egui::Context::default();
    let add = |app: &mut Desktop, path: &str| {
        app.add_project(&ctx, base.join(path));
        while !app.adding.jobs.is_empty() {
            thread::sleep(Duration::from_millis(5));
            app.finish_adding(&ctx);
        }
    };
    add(&mut app, "main");
    assert_eq!(app.workspace, Some(base.join("main")));
    add(&mut app, "linked/deep");
    assert_eq!(app.error, None);
    assert_eq!(app.workspace, Some(base.join("linked")));
    assert_eq!(app.projects.len(), 1);
    Ok(())
}

#[test]
fn an_owner_answers_a_plain_launch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let mut first = owner(&profile)?;
    let launch = thread::spawn(move || claim(&profile, None, ANSWER_LIMIT, false));
    let (asked, second) = answer(&mut first, launch);
    assert!(asked && owned(second?).is_none());
    assert!(first.opening.is_empty());
    Ok(())
}

#[test]
fn only_a_profile_that_cannot_be_locked_opens_unguarded() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let broken = root.path().join("broken");
    ruca_sessions::Store::at(&broken)?;
    fs::write(broken.join(REQUESTS), "")?;
    assert!(matches!(
        claim(&broken, None, SHORT, false)?,
        Claim::Unguarded(_)
    ));
    // Another window is known here, so a request that cannot be written ends the launch.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let profile = root.path().join("profile");
        let _first = owner(&profile)?;
        let folder = Open::Path(root.path().join(std::ffi::OsStr::from_bytes(b"\xff")));
        assert!(claim(&profile, Some(&folder), SHORT, false).is_err());
        assert_eq!(waiting(&profile), 0);
    }
    Ok(())
}

#[test]
fn a_background_start_never_raises_the_window_that_won() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    // Another command looks whether a window runs. That is not a window.
    let (_, looking) = prepare(&profile)?;
    looking.lock_shared()?;
    let (background, start) = (profile.clone(), Instant::now());
    let next = thread::spawn(move || claim(&background, None, ANSWER_LIMIT, true));
    thread::sleep(SHORT);
    looking.unlock()?;
    let _won = owned(next.join().unwrap()?).expect("no window had the profile");
    // The loser of two starts at once meets the lock only here.
    assert!(owned(claim(&profile, None, ANSWER_LIMIT, true)?).is_none());
    assert!(start.elapsed() < ANSWER_LIMIT);
    assert_eq!(waiting(&profile), 0);
    Ok(())
}

#[test]
fn a_later_launch_hands_over_a_file_and_a_link() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    listen_untold(&mut h, &profile)?;
    let folder = h.state().workspace.clone().unwrap();
    fs::write(folder.join("later.md"), "# Later")?;
    for (open, shown) in [
        (Open::Path(folder.join("later.md")), true),
        (Open::argument("ruca://x\u{202e}<b>".as_ref()), false),
    ] {
        let profile = profile.clone();
        let launch = thread::spawn(move || claim(&profile, Some(&open), LONG, false));
        let until = Instant::now() + 2 * LONG;
        let done = |h: &egui_kittest::Harness<'_, Desktop>| match shown {
            true => {
                matches!(h.state().front_tab(), Some(crate::Tab::File(p)) if p == Path::new("later.md"))
            }
            false => h.state().error.is_some(),
        };
        while (!launch.is_finished() || !done(&h)) && Instant::now() < until {
            h.run_steps(1);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(owned(launch.join().unwrap()?).is_none());
        assert!(done(&h));
    }
    let error = h.state().error.clone().unwrap();
    assert!(error.starts_with("Ruca can't open this link."), "{error}");
    assert!(!error.contains("<b>"));
    Ok(())
}

#[test]
fn a_launch_waits_for_the_open_confirmation_before_taking_the_link() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    listen_untold(&mut h, &profile)?;
    let project = h.state().projects[0].clone();
    let app = h.state_mut();
    app.prompt = Some(crate::sidebar::Prompt::RemoveProject(project));
    app.instance
        .as_mut()
        .unwrap()
        .opening
        .push_back(Open::argument("ruca://unsupported".as_ref()));
    let count = |app: &Desktop| app.instance.as_ref().unwrap().opening.len();
    h.run_steps(4);
    assert_eq!(count(h.state()), 1);
    h.key_press(egui::Key::Escape);
    h.run_steps(6);
    assert_eq!(count(h.state()), 0);
    assert_eq!(h.state().projects.len(), 1);
    assert!(
        h.state()
            .error
            .as_deref()
            .is_some_and(|s| s.contains("open this link"))
    );
    Ok(())
}
