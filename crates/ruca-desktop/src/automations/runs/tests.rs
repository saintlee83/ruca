//! Disabled schedules, manually recorded run rows, no scheduler or provider.
use super::*;
use crate::{Desktop, Page, automations::settled, tabs::Tab};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::{
    Provider,
    bots::Role,
    schedule::{
        Schedule,
        local::{Save, Target, Timing},
    },
};
use rusqlite::{Connection, params};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn register(app: &Desktop, folder: &Path, name: &str) -> io::Result<BotTarget> {
    let chats = app.sessions.chats()?;
    let id = chats.register_bot(
        folder,
        Provider::Codex,
        Role {
            name: name.into(),
            purpose: "Check a local fixture".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    BotTarget::capture(&chats.bot(id)?)
}

fn rule(app: &Desktop, bot: &BotTarget, name: &str) -> io::Result<Schedule> {
    app.sessions.chats()?.save_local_schedule(
        Save::Create { enabled: false },
        Target::Bot(bot),
        name,
        "Configured prompt",
        Timing::Interval(3600),
    )
}

fn record(
    app: &Desktop,
    rule: &Schedule,
    slot: u64,
    started: u64,
    answer: Option<&str>,
) -> io::Result<Uuid> {
    let chats = app.sessions.chats()?;
    let bot = chats.bot(rule.bot)?;
    let chat = chats.create(&bot.cwd, bot.provider)?;
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    let id = chat.to_string();
    db.execute(
        "INSERT INTO bot_work(chat,bot,title,created,error) VALUES(?,?,?,?,?)",
        params![
            id,
            rule.bot.to_string(),
            &rule.name,
            started,
            answer.is_none().then_some("Agent unavailable")
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
        params![rule.id.to_string(), slot, id],
    )
    .unwrap();
    if let Some(result) = answer {
        for (prompt, body) in [
            ("Prompt at launch", result),
            ("After launch", "Later chat reply"),
        ] {
            db.execute("INSERT INTO turns(chat,session,prompt,answer,state,created,finished) VALUES(?,?,?,?,'completed',?,?)",
                params![id,Uuid::new_v4().to_string(),prompt,body,started,started+1500]).unwrap();
        }
    }
    Ok(chat)
}

fn app(root: &Path) -> io::Result<Desktop> {
    let store = ruca_workspace::Store::new(root.join("profile"));
    for name in ["alpha", "beta"] {
        let folder = root.join(name);
        fs::create_dir(&folder)?;
        fs::write(folder.join("notes"), "original")?;
        store.add(&folder)?;
    }
    let mut app = Desktop::new(store)?;
    app.page = Page::Automations;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    Ok(app)
}

fn view(app: Desktop, width: f32) -> Window {
    let mut h = Harness::builder()
        .with_size(vec2(width, 820.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    settled(&mut h);
    h
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
    settled(h);
}

#[track_caller]
fn wait(h: &mut Window, label: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label(label).is_none() {
        assert!(
            Instant::now() < until,
            "missing {label}, problem {:?}",
            h.state().automations.error
        );
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn title(name: &str, id: Uuid) -> String {
    format!("View run · {name} · {id}")
}

#[test]
fn outcome_windows_use_scheduled_time_and_exclude_future_pending_and_interrupted_records() {
    let now = 20 * DAY;
    let record = |slot_ms, state: &str| Run {
        slot_ms,
        created_ms: now,
        state: state.into(),
        id: Uuid::new_v4(),
        chat: Uuid::new_v4(),
        bot: Uuid::new_v4(),
        turn: None,
        workspace: "local".into(),
        error: None,
        in_terminal: false,
        session: None,
    };
    let rows = [
        record(now - DAY, "completed"),
        record(now - 7 * DAY, "failed"),
        record(now - 2 * DAY, "completed"),
        record(now + 1, "failed"),
        record(now - 7 * DAY - 1, "completed"),
        record(now, "queued"),
        record(now, "running"),
        record(now, "waiting"),
        record(now, "interrupted"),
        record(now, "canceled"),
        record(now, "error"),
    ];
    assert_eq!(counts(&rows, now), [1, 1, 2, 2]);
    assert_eq!(Status::of(&rows[5]), Status::Running);
    assert_eq!(Status::of(&rows[7]), Status::Waiting);
    assert_eq!(Status::of(&rows[9]), Status::Interrupted);
    assert_eq!(searchable("한글"), searchable("한글"));
}

#[test]
fn duplicate_rule_names_filter_by_id_and_cards_and_search_combine_without_losing_state()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let first = register(&app, &app.projects[0].path, "코드 리뷰")?;
    let second = register(&app, &app.projects[1].path, "Release")?;
    let a = rule(&app, &first, "Build")?;
    let b = rule(&app, &second, "Build")?;
    let now = crate::sidebar::now_ms();
    let good = record(&app, &a, now - 90_000, now - 80_000, Some("Reviewed"))?;
    let bad = record(&app, &b, now - 90_000, now - 80_000, None)?;
    let earlier = record(&app, &a, now - 2 * DAY, now - 2 * DAY, Some("Older"))?;
    let mut h = view(app, 1060.);
    click(&mut h, "Runs");
    for chat in [good, bad, earlier] {
        h.get_by_label(&title("Build", chat));
    }
    h.get_by_label("Succeeded · 7d · 2");
    click(&mut h, "Failed · 24h · 1");
    h.get_by_label(&title("Build", bad));
    assert!(h.query_by_label(&title("Build", good)).is_none());
    click(&mut h, &title("Build", bad));
    h.get_by_label("Agent unavailable");
    wait(&mut h, "No turn was recorded for this run.");
    click(&mut h, "Back to runs");
    assert!(h.query_by_label(&title("Build", good)).is_none());
    click(&mut h, "Clear filters");
    click(&mut h, "Filter by automation · All automations");
    click(
        &mut h,
        &format!(
            "Build · {} · {}",
            place(&first.cwd),
            &a.id.simple().to_string()[..8]
        ),
    );
    assert_eq!(h.state().automations.dashboard.scope, Some(a.id));
    h.get_by_label(&title("Build", good));
    assert!(h.query_by_label(&title("Build", bad)).is_none());
    click(&mut h, "Succeeded · 24h · 1");
    assert!(h.query_by_label(&title("Build", earlier)).is_none());
    h.state_mut().automations.dashboard.query = "not in the stored name".into();
    h.run_steps(2);
    h.get_by_label("No matching runs.");
    h.state_mut().automations.dashboard.query = "리뷰".into();
    h.run_steps(2);
    h.get_by_label(&title("Build", good));
    assert!(h.query_by_label(&title("Build", bad)).is_none());
    Ok(())
}

#[test]
fn last_run_uses_actual_launch_order_and_history_shows_the_original_turn_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let bot = register(&app, app.workspace.as_deref().unwrap(), "Logs")?;
    let schedule = rule(&app, &bot, "Nightly")?;
    let now = crate::sidebar::now_ms();
    record(
        &app,
        &schedule,
        now - 140_000,
        now - 130_000,
        Some("Older result"),
    )?;
    let newest = record(
        &app,
        &schedule,
        now - 190_000,
        now - 75_000,
        Some("Actual latest"),
    )?;
    let mut h = view(app, 1090.);
    click(&mut h, "Succeeded · 1m");
    wait(&mut h, "Actual latest");
    assert!(h.query_by_label("Later chat reply").is_none());
    click(&mut h, "Original prompt");
    h.run_steps(8);
    h.get_by_label("Prompt at launch");
    h.get_by_label("Duration  1.5s");
    click(&mut h, "Older run");
    wait(&mut h, "Older result");
    assert!(h.query_by_label("Actual latest").is_none());
    click(&mut h, "Newer run");
    wait(&mut h, "Actual latest");
    // The output is as large as the chat's text.
    let height = |h: &Window| h.get_by_label("Actual latest").rect().height();
    let before = height(&h);
    h.state_mut().settings.chat_appearance.step(12.);
    h.run_steps(2);
    assert!(height(&h) > before * 1.6, "{before} {}", height(&h));
    click(&mut h, "Back to automation");
    h.get_by_label("Recent runs");
    h.get_by_label("Edit");
    click(&mut h, "View runs");
    assert_eq!(h.state().automations.dashboard.scope, Some(schedule.id));
    click(&mut h, &title("Nightly", newest));
    wait(&mut h, "Actual latest");
    click(&mut h, "Open in Chat");
    assert!(matches!(h.state().front_tab(),Some(Tab::Conversation(id,_)) if *id==newest));
    assert_eq!(h.state().page, Page::Workbench);
    Ok(())
}

#[test]
fn a_running_detail_reads_new_output_on_history_refresh_and_manual_reload() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let chats = app.sessions.chats()?;
    let id = chats.register_bot(
        app.workspace.as_deref().unwrap(),
        Provider::Gemini,
        Role {
            name: "Streaming".into(),
            purpose: "Review this workspace".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let bot = BotTarget::capture(&chats.bot(id)?)?;
    let schedule = rule(&app, &bot, "Live review")?;
    let now = crate::sidebar::now_ms();
    let chat = record(&app, &schedule, now, now, None)?;
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE bot_work SET error=NULL WHERE chat=?",
        [chat.to_string()],
    )
    .unwrap();
    // Hold the synthetic turn inside the launch grace period with no real provider.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created)
        VALUES(?,?,'Review','First chunk','running',?)",
        params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            now + 3_600_000
        ],
    )
    .unwrap();
    let number = db.last_insert_rowid();
    let mut h = view(app, 1060.);
    click(&mut h, "Runs");
    click(&mut h, &title("Live review", chat));
    wait(&mut h, "First chunk");
    let update = |text: &str| {
        db.execute(
            "UPDATE turns SET answer=? WHERE number=?",
            params![text, number],
        )
        .unwrap();
    };
    let tick = |h: &mut Window| {
        h.state_mut().automations.read_at = Instant::now().checked_sub(Duration::from_secs(5));
        settled(h);
    };
    update("Second chunk");
    h.run_steps(6);
    h.get_by_label("First chunk");
    assert!(h.query_by_label("Second chunk").is_none());
    tick(&mut h);
    wait(&mut h, "Second chunk");
    let run = &h.state().automations.listed.as_ref().unwrap()[0].runs[0];
    assert_eq!(run.turn, Some(number as u64));
    assert_eq!(run.state, "running");
    db.execute(
        "UPDATE turns SET answer='Final answer',state='completed' WHERE number=?",
        [number],
    )
    .unwrap();
    tick(&mut h);
    wait(&mut h, "Final answer");
    update("Manual refresh");
    tick(&mut h);
    h.get_by_label("Final answer");
    click(&mut h, "Refresh");
    wait(&mut h, "Manual refresh");
    Ok(())
}

#[test]
fn a_moved_schedule_opens_the_original_workspace_only_after_navigation_accepts() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(root.path())?;
    let current = app.workspace.clone().unwrap();
    let other = app
        .projects
        .iter()
        .find(|p| p.path != current)
        .unwrap()
        .path
        .clone();
    let original = register(&app, &other, "Original owner")?;
    let new = register(&app, &current, "Current owner")?;
    let schedule = rule(&app, &original, "Review")?;
    let chat = record(&app, &schedule, 1500, 1800, Some("In old folder"))?;
    app.sessions.chats()?.save_local_schedule(
        Save::Edit(&schedule),
        Target::Bot(&new),
        "Renamed",
        "New prompt",
        Timing::Interval(120),
    )?;
    let explorer = app.explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    explorer.documents[0].text.push('!');
    let mut h = view(app, 1040.);
    click(&mut h, "Runs");
    click(&mut h, &title("Renamed", chat));
    wait(&mut h, "In old folder");
    h.get_by_label(&destination(
        &h.state().automations.listed.as_ref().unwrap()[0].runs[0],
        &h.state().automations.bots,
    ));
    click(&mut h, "Open in Chat");
    h.get_by_label("Unsaved Changes");
    click(&mut h, "Cancel");
    assert_eq!(h.state().workspace.as_ref(), Some(&current));
    assert!(h.state().has_edits());
    assert!(!h.state().benches.contains_key(&other));
    click(&mut h, "Open in Chat");
    click(&mut h, "Don't Save");
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    assert!(matches!(h.state().front_tab(),Some(Tab::Conversation(id,_)) if *id==chat));
    assert_eq!(fs::read_to_string(current.join("notes"))?, "original");
    Ok(())
}

#[test]
fn narrow_viewports_leave_the_run_and_its_actions_inside_the_screen() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let bot = register(&app, app.workspace.as_deref().unwrap(), "Inspector")?;
    let name = "A very long report title with 한글 and repeated words".repeat(3);
    let schedule = rule(&app, &bot, &name)?;
    let now = crate::sidebar::now_ms();
    let chat = record(
        &app,
        &schedule,
        now - 90_000,
        now - 81_000,
        Some("Done here"),
    )?;
    let mut h = view(app, 890.);
    let bounds = |h: &Window, label: &str| {
        let rect = h.get_by_label(label).rect();
        assert!(
            rect.is_positive() && h.ctx.screen_rect().contains_rect(rect),
            "{label} at {rect:?}"
        );
    };
    bounds(&h, "Succeeded · 1m");
    h.set_size(vec2(432., 820.));
    h.run_steps(4);
    bounds(&h, "Succeeded · 1m");
    click(&mut h, "Runs");
    bounds(&h, "Succeeded · 24h · 1");
    bounds(&h, &title(&name, chat));
    click(&mut h, &title(&name, chat));
    wait(&mut h, "Done here");
    bounds(&h, "Back to runs");
    bounds(&h, "Open in Chat");
    bounds(&h, "Automation details");
    click(&mut h, "Automation details");
    bounds(&h, "Edit");
    click(&mut h, "View runs");
    click(&mut h, &title(&name, chat));
    h.state_mut().automations.listed.as_mut().unwrap()[0]
        .runs
        .clear();
    h.run_steps(3);
    h.get_by_label("This run is no longer in recent history.");
    assert!(h.query_by_label("Open in Chat").is_none());
    Ok(())
}

/// Runs Git with an identity of its own.
fn git(repo: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

/// Two projects: `docs`, a folder and the one that is open, and `app`, a Git project.
fn with_git(root: &Path) -> io::Result<(Desktop, ruca_workspace::Project)> {
    let store = ruca_workspace::Store::new(root.join("profile"));
    let docs = root.join("docs");
    fs::create_dir(&docs)?;
    store.add(&docs)?;
    let repo = root.join("app");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
    let project = store.add(&repo)?;
    let mut app = Desktop::new(store)?;
    app.page = Page::Automations;
    Ok((app, project))
}

/// The sidebar reads the other projects' worktrees in the background.
fn listed(h: &mut Window, project: &Path) {
    let until = Instant::now() + Duration::from_secs(60);
    while !h.state().listings.contains_key(project) {
        assert!(Instant::now() < until, "the project was not listed");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn the_editor_offers_new_run_and_reopens_it_with_its_project_and_base() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, project) = with_git(root.path())?;
    git(&project.path, &["branch", "release"]);
    let bin = root.path().join("bin");
    fs::create_dir(&bin)?;
    fs::write(bin.join("codex"), "#!/bin/sh\nexit 7\n")?;
    crate::program::executable(bin.join("codex"))?;
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    let mut h = view(app, 1280.);
    // A Modal's row takes pointer presses, not accessibility clicks.
    let press = |h: &mut Window, label: &str| {
        let pos = h.get_by_label(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.run_steps(3);
    };
    listed(&mut h, &project.path);
    click(&mut h, "Weekday repo audit");
    press(&mut h, "New run");
    h.get_by_label("Create from");
    h.get_by_label("Project default");
    for field in h.get_all_by_role(egui::accesskit::Role::TextInput) {
        assert!(field.rect().width() <= 520., "{:?}", field.rect());
    }
    let editor = h.state_mut().automations.editor.as_mut().unwrap();
    editor.base_picker.query = "release".into();
    wait(&mut h, "release");
    press(&mut h, "release");
    h.get_by_label("Use project default");
    h.get_by_label("Create paused").scroll_to_me();
    h.run_steps(20);
    press(&mut h, "Create paused");
    press(&mut h, "Create");
    let problem = |h: &Window| {
        let editor = h.state().automations.editor.as_ref();
        editor.and_then(|e| e.error.clone())
    };
    assert!(h.state().automations.editor.is_none(), "{:?}", problem(&h));
    let chats = h.state().sessions.chats()?;
    let saved = chats.schedules(None)?.pop().unwrap();
    assert!(!saved.enabled);
    assert_eq!(
        saved.new_run.as_ref().unwrap().base.as_deref(),
        Some("refs/heads/release")
    );
    assert_eq!(chats.bot(saved.bot)?.cwd, project.path);
    assert_eq!(h.state().store.workspaces(&project, false)?.len(), 1);

    settled(&mut h);
    click(&mut h, "Weekday repo audit");
    h.get_by_label("New worktree from release");
    click(&mut h, "Edit");
    h.get_by_label("Use project default");
    press(&mut h, "Worktree");
    assert!(h.query_by_label("Create from").is_none());
    press(&mut h, "Save Changes");
    assert!(h.state().automations.editor.is_none(), "{:?}", problem(&h));
    let after = chats.schedule_by_id(saved.id)?;
    assert!(after.new_run.is_none() && !after.enabled);
    Ok(())
}

#[test]
fn a_new_run_opens_the_worktree_it_made_or_says_that_it_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (app, project) = with_git(root.path())?;
    let schedule = app.sessions.chats()?.save_local_schedule(
        Save::Create { enabled: false },
        Target::NewRun {
            project: &project.path,
            provider: Provider::Codex,
            base: None,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
    )?;
    let made = record(&app, &schedule, 1000, 2000, Some("Made here"))?;
    let failed = record(&app, &schedule, 5000, 6000, None)?;
    let mut h = view(app, 1280.);
    listed(&mut h, &project.path);
    // Another process makes the worktree after the sidebar was read.
    let worktree = h
        .state()
        .store
        .create_worktree(&project, "auto-audit-1", None)?;
    let db =
        Connection::open(h.state().store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    for (chat, folder) in [
        (made, worktree.path.canonicalize()?),
        (failed, worktree.path.with_file_name("auto-audit-2")),
    ] {
        db.execute(
            "UPDATE chats SET cwd=? WHERE id=?",
            params![
                serde_json::to_vec(folder.as_os_str()).unwrap(),
                chat.to_string()
            ],
        )
        .unwrap();
    }
    h.state_mut().automations.read_at = None;
    settled(&mut h);
    click(&mut h, "Runs");
    click(&mut h, &title("Audit", failed));
    click(&mut h, "Open in Chat");
    let error = h.state().automations.error.clone().unwrap();
    assert!(
        error.starts_with("This run’s worktree is not available"),
        "{error}"
    );
    assert_ne!(h.state().workspace.as_ref(), Some(&project.path));
    click(&mut h, "Back to runs");
    click(&mut h, &title("Audit", made));
    wait(&mut h, "Made here");
    click(&mut h, "Open in Chat");
    assert_eq!(h.state().workspace.as_ref(), Some(&worktree.path));
    assert!(matches!(h.state().front_tab(),Some(Tab::Conversation(id,_)) if *id==made));
    Ok(())
}

#[test]
fn a_skipped_run_shows_why_and_offers_no_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let bot = register(&app, app.workspace.as_deref().unwrap(), "Logs")?;
    let schedule = rule(&app, &bot, "Nightly")?;
    let now = crate::sidebar::now_ms();
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    let skipped = |age, state: &str| -> io::Result<Uuid> {
        let chat = record(&app, &schedule, now - age, now - age, None)?;
        db.execute(
            "INSERT INTO schedule_run_options(chat,schedule,state,stdout,stderr) VALUES(?,?,?,'','no open pull request')",
            params![chat.to_string(), schedule.id.to_string(), state],
        )
        .unwrap();
        Ok(chat)
    };
    skipped(90_000, "skipped_missed")?;
    let precheck = skipped(80_000, "skipped_precheck")?;
    let mut h = view(app, 1060.);
    h.get_by_label("Precheck skipped · 1m");
    click(&mut h, "Runs");
    h.get_by_label("Failed · 24h · 0");
    click(&mut h, &title("Nightly", precheck));
    wait(&mut h, "no open pull request");
    h.get_by_label("Precheck skipped");
    assert!(h.query_by_label("Open in Chat").is_none());
    click(&mut h, "Older run");
    h.get_by_label("Skipped");
    Ok(())
}

/// A run that works in `session`, whose record says `state`.
#[cfg(unix)]
fn terminal_run(app: &Desktop, rule: &Schedule, session: Uuid, state: &str) -> io::Result<Uuid> {
    let now = crate::sidebar::now_ms();
    let run = record(app, rule, now, now, None)?;
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute("UPDATE bot_work SET error=NULL", []).unwrap();
    db.execute(
        "INSERT INTO schedule_terminal_runs(run,session,state,started,finished) VALUES(?,?,?,?,?)",
        params![
            run.to_string(),
            session.to_string(),
            state,
            now,
            (state != "waiting").then_some(now)
        ],
    )
    .unwrap();
    Ok(run)
}

#[cfg(unix)]
#[test]
fn a_finished_terminal_run_opens_its_terminal_in_the_workspace_it_ran_in() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = app(root.path())?;
    let mut other = app.projects.iter().map(|p| p.path.clone());
    let other = other.find(|p| Some(p) != app.workspace.as_ref());
    let other = other.unwrap();
    let rule = rule(&app, &register(&app, &other, "Owner")?, "Audit")?;
    // A folder as the worker cannot start one. Its session has ended, as after a restart.
    let profile = app.store.profile_dir();
    assert!(app.sessions.start(&other, &[], profile).is_err());
    let session = app.sessions.list()?[0].id;
    let run = terminal_run(&app, &rule, session, "completed")?;
    let mut h = view(app, 1040.);
    click(&mut h, "Runs");
    click(&mut h, &title("Audit", run));
    wait(&mut h, "Open its terminal to read what the agent wrote.");
    assert!(h.query_by_label("Open in Chat").is_none());
    click(&mut h, "Open Terminal");
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    assert_eq!(h.state().page, Page::Workbench);
    let shown = |h: &Window| {
        let tabs = &h.state().benches[&other].list;
        tabs.iter().filter(|tab| tab.has_session(session)).count()
    };
    assert_eq!(shown(&h), 1);
    // The next time it is only brought to the front.
    let key = crate::activity::ThreadKey::Terminal(session);
    h.state_mut().open_thread(other.clone(), key);
    h.run_steps(2);
    assert_eq!(shown(&h), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_run_that_waits_in_its_terminal_says_so_and_is_notified_of_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = app(root.path())?;
    let here = app.workspace.clone().unwrap();
    let rule = rule(&app, &register(&app, &here, "Owner")?, "Audit")?;
    let session = Uuid::new_v4();
    let run = terminal_run(&app, &rule, session, "waiting")?;
    let waiting = app.sessions.chats()?.waiting_runs()?;
    let key = crate::activity::ThreadKey::Terminal(session);
    // At the start one notification tells of all whose agents asked something.
    app.unopened.on = true;
    assert!(app.waiting_news(waiting.clone()).is_empty());
    app.unopened.at_start = Some([session].into());
    assert!(app.waiting_news(waiting.clone()).is_empty());
    // It does not tell of another one, which waits without a word or since then.
    app.automations.waiting = None;
    app.unopened.at_start = Some([].into());
    let news = app.waiting_news(waiting.clone());
    assert_eq!(news.len(), 1);
    assert_eq!(news[0].0, "Audit needs your input.");
    assert_eq!((&news[0].2, news[0].3), (&here, key));
    assert!(app.waiting_news(waiting.clone()).is_empty());
    // It went on, and waits again.
    assert!(app.waiting_news(Vec::new()).is_empty());
    let muted = here.to_str().unwrap().to_owned();
    app.settings.muted_workspaces.push(muted);
    assert!(app.waiting_news(waiting.clone()).is_empty());
    app.settings.muted_workspaces.clear();
    app.waiting_news(Vec::new());
    assert_eq!(app.waiting_news(waiting).len(), 1);
    let mut h = view(app, 1040.);
    click(&mut h, "Runs");
    click(&mut h, &title("Audit", run));
    wait(&mut h, "Open Terminal");
    h.get_by_label("Needs input");
    Ok(())
}
