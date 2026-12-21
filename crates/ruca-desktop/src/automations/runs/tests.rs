//! Disabled schedules, manually recorded run rows, no scheduler or provider.
use super::*;
use crate::{Desktop, Page, tabs::Tab};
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
    h.run_steps(4);
    h
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

#[track_caller]
fn wait(h: &mut Window, label: &str) {
    let until = Instant::now() + Duration::from_secs(12);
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
        chat: Uuid::new_v4(),
        bot: Uuid::new_v4(),
        turn: None,
        workspace: "local".into(),
        error: None,
    };
    let rows = [
        record(now - DAY, "completed"),
        record(now - 7 * DAY, "failed"),
        record(now - 2 * DAY, "completed"),
        record(now + 1, "failed"),
        record(now - 7 * DAY - 1, "completed"),
        record(now, "queued"),
        record(now, "running"),
        record(now, "interrupted"),
        record(now, "canceled"),
        record(now, "error"),
    ];
    assert_eq!(counts(&rows, now), [1, 1, 2, 2]);
    assert_eq!(Status::of(&rows[5]), Status::Running);
    assert_eq!(Status::of(&rows[8]), Status::Interrupted);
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
        h.state_mut().automations.listed.as_mut().unwrap().0 =
            Instant::now() - Duration::from_secs(5);
        h.run_steps(2);
    };
    update("Second chunk");
    h.run_steps(6);
    h.get_by_label("First chunk");
    assert!(h.query_by_label("Second chunk").is_none());
    tick(&mut h);
    wait(&mut h, "Second chunk");
    let run = &h.state().automations.listed.as_ref().unwrap().1[0].runs[0];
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
        &h.state().automations.listed.as_ref().unwrap().1[0].runs[0],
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
    h.state_mut().automations.listed.as_mut().unwrap().1[0]
        .runs
        .clear();
    h.run_steps(3);
    h.get_by_label("This run is no longer in recent history.");
    assert!(h.query_by_label("Open in Chat").is_none());
    Ok(())
}
