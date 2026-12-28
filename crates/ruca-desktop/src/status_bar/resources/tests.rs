use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::time::Instant;

fn row(root: &Path, workspace: &str, label: &str) -> Pane {
    let project = root.join("Garden");
    let path = project.join(workspace);
    Pane {
        target: Request {
            workspace: path.clone(),
            cwd: path,
            id: Uuid::new_v4(),
        },
        project,
        project_name: "Garden".into(),
        workspace_name: workspace.into(),
        name: label.into(),
        status: "Idle",
    }
}

struct Fixture {
    app: Desktop,
    rows: Vec<Pane>,
    open: Option<(PathBuf, Uuid)>,
}

type Window = Harness<'static, Fixture>;

fn window(root: &Path) -> io::Result<Window> {
    let mut app = Desktop::new(crate::Store::new(root.join("profile")))?;
    let rows = vec![
        row(root, "alpha", "Build command"),
        row(root, "alpha", "Test suite"),
        row(root, "beta", "Monitor"),
    ];
    app.usage.samples = Some(Ok(rows
        .iter()
        .enumerate()
        .map(|(at, pane)| {
            (
                pane.target.id,
                Sample {
                    pid: 100 + at as u32,
                    cpu: 5.,
                    bytes: 24 * 1024 * 1024,
                },
            )
        })
        .collect()));
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 680.))
        .build_state(
            |ctx, s: &mut Fixture| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(open) = s.app.usage.segment(ui, &s.rows) {
                        s.open = Some(open);
                    }
                });
                s.app.resource_confirmation(ctx, &s.rows);
            },
            Fixture {
                app,
                rows,
                open: None,
            },
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(h)
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(12);
}

#[test]
fn status_count_does_not_poll_the_profile_until_the_manager_is_visible() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("absent-profile");
    let rows = vec![row(tmp.path(), "alpha", "Build")];
    let ctx = egui::Context::default();
    let mut usage = Usage::default();
    let tick = |usage: &mut Usage, focused, minimized, opened| {
        let mut raw = egui::RawInput {
            focused,
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .minimized = Some(minimized);
        let _ = ctx.run(raw, |ctx| {
            if opened {
                egui::Popup::open_id(ctx, popup_id(ctx));
            } else {
                egui::Popup::close_id(ctx, popup_id(ctx));
            }
            usage.follow(ctx, &profile, &rows);
        });
    };
    for (focused, minimized, opened) in [
        (true, false, false),
        (false, false, true),
        (true, true, true),
    ] {
        tick(&mut usage, focused, minimized, opened);
        assert!(usage.scope.is_empty() && usage.asked.is_none() && usage.job.is_none());
    }
    tick(&mut usage, true, false, true);
    let first = usage.asked.unwrap();
    assert_eq!(usage.scope.len(), 1);
    tick(&mut usage, true, false, true);
    assert_eq!(usage.asked, Some(first));
    usage.asked = Some(first - EVERY);
    tick(&mut usage, false, false, true);
    assert!(usage.asked.is_none() && usage.samples.is_none());
    let until = Instant::now() + Duration::from_secs(5);
    while usage.job.is_some() {
        tick(&mut usage, true, false, false);
        assert!(Instant::now() < until);
    }
    assert!(usage.asked.is_none());
    tick(&mut usage, true, false, true);
    assert!(usage.asked.is_some());
    usage.hide(&ctx);
    assert!(usage.asked.is_none() && !egui::Popup::is_id_open(&ctx, popup_id(&ctx)));
    assert!(!profile.exists());
    Ok(())
}

#[test]
fn an_actual_click_starts_measurements_and_escape_stops_polling() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let rows = vec![row(temp.path(), "alpha", "Shell")];
    let mut h = Harness::builder()
        .with_size(egui::vec2(860., 610.))
        .build_state(
            move |ctx, usage: &mut Usage| {
                usage.follow(ctx, &profile, &rows);
                egui::CentralPanel::default().show(ctx, |ui| {
                    usage.segment(ui, &rows);
                });
            },
            Usage::default(),
        );
    h.run_steps(4);
    assert!(h.state().asked.is_none());
    h.get_by_label("1 PTY").click();
    h.run_steps(4);
    h.get_by_label("Resource Manager");
    assert!(h.state().asked.is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Resource Manager").is_none());
    assert!(h.state().asked.is_none() && h.state().samples.is_none());
    Ok(())
}

#[test]
fn reopening_before_the_old_job_finishes_rejects_its_values_and_serializes_reads() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let rows = [row(tmp.path(), "alpha", "Build")];
    let scope = vec![rows[0].target.clone()];
    let id = scope[0].id;
    let (finish, wait) = std::sync::mpsc::channel();
    let mut usage = Usage {
        scope: scope.clone(),
        asked: Some(Instant::now()),
        job: Some((
            scope,
            Job::start(&ctx, move || {
                wait.recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)?;
                Ok((
                    Sampler::default(),
                    [(
                        id,
                        Sample {
                            pid: 55,
                            cpu: 30.,
                            bytes: 100,
                        },
                    )]
                    .into(),
                ))
            }),
        )),
        ..Default::default()
    };
    usage.hide(&ctx);
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| {},
    );
    egui::Popup::open_id(&ctx, popup_id(&ctx));
    usage.follow(&ctx, tmp.path(), &rows);
    assert!(
        usage
            .job
            .as_ref()
            .is_some_and(|(wanted, _)| wanted.is_empty())
    );
    assert!(usage.asked.is_none() && usage.samples.is_none());
    finish.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while usage.samples.is_none() {
        usage.follow(&ctx, tmp.path(), &rows);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert!(usage.samples.unwrap()?.is_empty());
    Ok(())
}

#[test]
fn resources_roll_up_each_workspace_and_reveal_the_selected_session() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    click(&mut h, "3 PTYs");
    h.get_by_label("CPU 15% · 72 MB");
    h.get_by_label("Resource Manager");
    h.get_by_label("Resources");
    h.get_by_label_contains("alpha  ·  CPU 10% · 48 MB");
    h.get_by_label_contains("beta  ·  CPU 5% · 24 MB");
    let target = h.state().rows[2].target.clone();
    let rect = h.get_by_label("Monitor").rect();
    click(&mut h, "Monitor");
    assert!(
        h.state().open.is_some(),
        "target {rect:?} did not open. Pending end {}",
        h.state().app.usage.ending.is_some()
    );
    assert_eq!(
        h.state().open.as_ref().map(|(p, id)| (p, *id)),
        Some((&target.workspace, target.id))
    );
    assert!(h.state().app.usage.ending.is_none());
    assert!(h.query_by_label("Resource Manager").is_none());
    Ok(())
}

#[test]
fn ptys_begin_collapsed_and_a_changed_group_cannot_end_new_sessions() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    click(&mut h, "3 PTYs");
    h.state_mut().rows[0].status = "Needs attention";
    click(&mut h, "PTYs (3)");
    assert!(h.query_by_label("Build command").is_none());
    h.get_by_label_contains("Garden / alpha").click();
    h.run_steps(15);
    h.get_by_label("Test suite");
    h.get_by_label("Build command");
    h.get_by_label("Needs attention · PID 100");
    h.get_by_label("Idle · PID 101");
    assert!(h.query_by_label("Monitor").is_none());
    click(&mut h, "End all in this workspace…");
    h.get_by_label("End 2 PTYs in Garden / alpha?");
    assert!(
        h.state()
            .app
            .usage
            .ending
            .as_ref()
            .unwrap()
            .current(&h.state().rows)
    );
    h.state_mut().rows[0].target.id = Uuid::new_v4();
    h.run_steps(3);
    h.get_by_label_contains("The selected terminals changed");
    assert!(h.get_by_label("End all").accesskit_node().is_disabled());
    click(&mut h, "Cancel");
    assert!(h.state().app.usage.ending.is_none());
    assert!(h.state().open.is_none());
    Ok(())
}

#[test]
fn a_session_confirmation_is_scoped_to_a_live_pane_and_its_launch_directory() {
    let root = Path::new("/sample");
    let mut rows = vec![row(root, "one", "build"), row(root, "two", "build")];
    let original = rows[0].target.clone();
    let end = Ending {
        targets: vec![original.clone()],
        group: false,
        name: "build".into(),
    };
    assert!(end.current(&rows));
    rows.reverse();
    assert!(end.current(&rows));
    rows[1].target.cwd.push("subfolder");
    assert!(!end.current(&rows));
    rows[1].target = original;
    rows[1].target.workspace.push("moved");
    assert!(!end.current(&rows));
    rows.pop();
    assert!(!end.current(&rows));
}

#[test]
fn a_late_measurement_cannot_repopulate_an_empty_or_changed_inventory() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let pane = row(tmp.path(), "alpha", "build");
    let id = pane.target.id;
    let scope = vec![pane.target.clone()];
    let mut usage = Usage {
        scope: scope.clone(),
        asked: Some(Instant::now()),
        job: Some((
            scope,
            Job::start(&ctx, move || {
                Ok((
                    Sampler::default(),
                    [(
                        id,
                        Sample {
                            pid: 555,
                            cpu: 99.,
                            bytes: 123,
                        },
                    )]
                    .into(),
                ))
            }),
        )),
        ..Default::default()
    };
    let until = Instant::now() + Duration::from_secs(5);
    while usage.job.is_some() {
        usage.follow(&ctx, tmp.path(), &[]);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert!(usage.scope.is_empty() && usage.samples.is_none());
    Ok(())
}

#[test]
fn the_inventory_keeps_split_panes_distinct_and_end_only_targets_the_confirmed_id() -> io::Result<()>
{
    use crate::{split::Split, tabs::Tabs, terminal::Terminal};
    use rusqlite::Connection;
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("garden");
    fs::create_dir_all(dir.join("sub"))?;
    let store = crate::Store::new(tmp.path().join("profile"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    // Empty records and locks model the session registry without a live
    // terminal. A directory cannot execute as a worker.
    let fake = |cwd: &Path, name: &str| -> io::Result<_> {
        let old = app.sessions.list()?;
        assert!(app.sessions.start(cwd, &[], cwd).is_err());
        let session = app
            .sessions
            .list()?
            .into_iter()
            .find(|s| !old.iter().any(|o| o.id == s.id))
            .unwrap();
        let folder = app
            .store
            .profile_dir()
            .join("sessions")
            .join(session.id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(folder.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(folder.join("session.sqlite3")).unwrap();
        db.execute("UPDATE session SET state='running',stop=0,error=NULL", [])
            .unwrap();
        let mut pane = Terminal::attach(app.sessions.open(session.id)?)?;
        pane.name = Some(name.into());
        Ok((pane, db, owner))
    };
    let (first, db1, _guard1) = fake(&path, "Build")?;
    let (second, db2, _guard2) = fake(&path.join("sub"), "Logs")?;
    let split = Tab::Terminal(Split::Branch {
        ratio: Default::default(),
        down: true,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(second)),
    });
    app.benches.insert(path.clone(), Tabs::new(vec![split], 0));
    // A workspace without a terminal costs nothing, however many there are.
    app.benches
        .insert(path.join("quiet"), Tabs::new(vec![Tab::Browser], 0));
    SEARCHES.set(0);
    let rows = app.resource_inventory();
    assert_eq!(rows.len(), 2);
    assert_eq!(SEARCHES.get(), 1);
    // The worker records the canonical launch path, including Windows'
    // extended-length prefix. The UI's workspace key is deliberately separate.
    assert_eq!(rows[1].target.cwd, path.join("sub").canonicalize()?);
    assert_eq!(rows[1].target.workspace, path);
    app.usage.ending = Some(Ending {
        targets: vec![rows[1].target.clone()],
        name: "Logs".into(),
        group: false,
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(780., 480.))
        .build_state(
            |ctx, app: &mut Desktop| app.resource_confirmation(ctx, &app.resource_inventory()),
            app,
        );
    h.run_steps(3);
    let stop = |db: &Connection| {
        db.query_row("SELECT stop FROM session", [], |row| row.get::<_, i32>(0))
            .unwrap()
    };
    assert_eq!((stop(&db1), stop(&db2)), (0, 0));
    h.get_by_label("End session").click();
    h.run_steps(4);
    assert!(h.state().usage.ending.is_none());
    assert_eq!((stop(&db1), stop(&db2)), (0, 1));
    h.state_mut().settings.status_hidden = vec!["resources".to_owned()];
    assert!(h.state().resource_inventory().is_empty());
    Ok(())
}

#[test]
fn what_moves_by_itself_rests_while_nobody_can_see_the_window() {
    let ctx = egui::Context::default();
    let after = |focused, covered: bool, minimized| {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("window-occluded"), covered));
        let mut input = egui::RawInput {
            focused,
            predicted_dt: 0.0,
            ..Default::default()
        };
        let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        window.minimized = Some(minimized);
        // What was asked for before the pass is over with it.
        let _ = ctx.run(input.clone(), |_| {});
        let asked = ctx.run(input, |ctx| animate(ctx, Duration::from_millis(50)));
        asked.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    let moves = Duration::from_millis(50);
    assert_eq!(after(true, false, false), moves);
    // Beside another window it is still seen, and with the keyboard whatever the system told.
    assert_eq!(after(false, false, false), moves);
    assert_eq!(after(true, true, false), moves);
    assert_eq!(after(false, true, false), Duration::MAX);
    assert_eq!(after(true, false, true), Duration::MAX);
}
