use super::*;
use egui::{OutputCommand, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::sync::atomic::{AtomicUsize, Ordering};

const URL: &str = "https://github.com/acme/app/pull/12";

fn pull(checks: Option<Outcome>) -> Preview {
    Preview {
        pull: true,
        state: "Open",
        title: "Fix the build".into(),
        author: Some("mona".into()),
        updated: None,
        additions: 5,
        deletions: 2,
        comments: 0,
        labels: vec![],
        checks,
    }
}

/// Answers from this repository, `acme/app`, whose #404 cannot be read.
pub(in crate::chat) fn answer(_: &Path, link: &Link) -> Found {
    let own = link.repository() == "acme/app";
    let preview = (link.number != 404).then(|| pull(Some(Outcome::Failing)));
    Found { own, preview }
}

fn previews(read: fn(&Path, &Link) -> Found) -> Previews {
    Previews {
        read,
        ..Default::default()
    }
}

pub(in crate::chat) fn install(ctx: &egui::Context, read: fn(&Path, &Link) -> Found) {
    *Previews::shared(ctx).lock().unwrap() = previews(read);
}

/// Steps until the text shows, for at most ten seconds.
fn wait_for<T>(h: &mut Harness<'_, T>, text: &str) {
    for _ in 0..1000 {
        h.run_steps(1);
        if h.query_by_label_contains(text).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{text} never showed");
}

fn step(urls: &[&str]) -> Step {
    Step {
        action: "Ran".into(),
        pulls: urls.iter().map(|url| (*url).to_owned()).collect(),
        ..Step::default()
    }
}

fn turn(steps: Vec<Step>, answer: &str) -> Turn {
    Turn {
        number: 1,
        session: ruca_sessions::Uuid::new_v4(),
        state: "completed".into(),
        prompt: String::new(),
        image_attachments: vec![],
        context_cleared: false,
        answer: answer.into(),
        error: None,
        created_ms: 0,
        steps,
        finished_ms: Some(1),
    }
}

#[test]
fn a_turn_names_the_pull_request_it_opened_with_its_checks_and_links_to_it() {
    let foreign = "https://github.com/evil/app/pull/13";
    let unread = "https://github.com/acme/app/pull/404";
    // The address in the answer alone must not make a line.
    let turn = turn(
        vec![step(&[URL, foreign]), step(&[URL, unread])],
        "Opened https://github.com/acme/app/pull/99",
    );
    let mut h = Harness::builder()
        .with_size(vec2(700.0, 200.0))
        .build_ui(|ui| opened(ui, &turn, Path::new("/w"), 2, true));
    install(&h.ctx, answer);
    // Each is read on its own.
    wait_for(&mut h, "Opened app#404");
    wait_for(&mut h, "Opened app#12");
    assert_eq!(h.get_all_by_label("Opened app#12").count(), 1);
    assert_eq!(h.get_all_by_label_contains("Fix the build").count(), 1);
    h.get_by_label("Checks failing");
    for absent in ["#13", "#99"] {
        assert!(h.query_by_label_contains(absent).is_none(), "{absent}");
    }
    h.get_by_label("Opened app#12").click();
    h.run_steps(1);
    let commands = &h.output().platform_output.commands;
    let opened = |c: &OutputCommand| matches!(c, OutputCommand::OpenUrl(open) if open.url == URL);
    assert!(commands.iter().any(opened), "{commands:?}");
}

#[test]
fn a_hovered_link_shows_its_card_once_read_and_one_that_cannot_be_read_stays_plain() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn counted(cwd: &Path, link: &Link) -> Found {
        READS.fetch_add(1, Ordering::SeqCst);
        answer(cwd, link)
    }
    let text = format!(
        "[first]({URL}) and\n\n[unread](https://github.com/acme/app/issues/404) and\n\n[site](https://example.invalid/acme)"
    );
    let mut cache = egui_commonmark::CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(vec2(700.0, 400.0))
        .build_ui(move |ui| {
            let p = theme::palette(ui.ctx());
            super::super::message::Message::new(1, 20.0, p, Path::new("/w"), true)
                .show(ui, &mut cache, &text);
        });
    install(&h.ctx, counted);
    h.run_steps(3);
    // Nothing is asked for a link that is only on screen.
    assert_eq!(READS.load(Ordering::SeqCst), 0);
    let hover = |h: &mut Harness<'_>, name: &str| {
        let at = h.get_by_role_and_label(Role::Link, name).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(60);
    };
    hover(&mut h, "first");
    wait_for(&mut h, "Fix the build");
    for shown in [
        "acme/app",
        "#12",
        "Open",
        "Checks failing",
        "mona",
        "+5",
        "-2",
    ] {
        h.get_by_label(shown);
    }
    hover(&mut h, "site");
    assert!(h.query_by_label("Fix the build").is_none());
    hover(&mut h, "unread");
    std::thread::sleep(Duration::from_millis(100));
    h.run_steps(60);
    assert!(h.query_by_label("acme/app").is_none());
    hover(&mut h, "first");
    h.get_by_label("Fix the build");
    assert_eq!(
        READS.load(Ordering::SeqCst),
        2,
        "each link once, no other site"
    );
}

#[test]
fn reads_are_bounded_and_a_failed_one_keeps_the_last_answer() {
    static READS: AtomicUsize = AtomicUsize::new(0);
    fn once(_: &Path, _: &Link) -> Found {
        let first = READS.fetch_add(1, Ordering::SeqCst) == 0;
        Found {
            own: true,
            preview: first.then(|| pull(Some(Outcome::Pending))),
        }
    }
    let ctx = egui::Context::default();
    let cwd = Path::new("/w");
    let link = |n: usize| Link::parse(&format!("https://github.com/acme/app/pull/{n}")).unwrap();
    let mut store = previews(|_, _| {
        std::thread::sleep(Duration::from_millis(200));
        Found::default()
    });
    for n in 1..=5 {
        assert_eq!(store.find(&ctx, cwd, &link(n), |_| None), None);
    }
    assert_eq!(store.entries.len(), RUNNING);

    let mut store = previews(once);
    let until = Instant::now() + Duration::from_secs(90);
    let settle = |store: &mut Previews, age: Option<Duration>| {
        store.find(&ctx, cwd, &link(1), |_| age);
        loop {
            assert!(Instant::now() < until, "the link was never read");
            let found = store.find(&ctx, cwd, &link(1), |_| None);
            if store.entries.values().all(|entry| entry.job.is_none()) {
                return found.unwrap();
            }
            std::thread::yield_now();
        }
    };
    let first = settle(&mut store, None);
    assert_eq!(settle(&mut store, None), first);
    assert_eq!(settle(&mut store, Some(BACKGROUND)), first);
    assert_eq!(READS.load(Ordering::SeqCst), 1);
    assert_eq!(settle(&mut store, Some(Duration::ZERO)), first);
    assert_eq!(READS.load(Ordering::SeqCst), 2);

    let mut store = previews(answer);
    for n in 1..=KEPT + 5 {
        while store.known(cwd, &link(n)).is_none() {
            assert!(Instant::now() < until, "link {n} was never read");
            store.find(&ctx, cwd, &link(n), |_| None);
            std::thread::yield_now();
        }
    }
    assert_eq!(store.entries.len(), KEPT);
    assert!(store.known(cwd, &link(1)).is_none());
}

#[test]
fn only_awaited_checks_are_read_often_and_a_finished_pull_request_never() {
    let found = |state, checks| Found {
        own: true,
        preview: Some(Preview {
            state,
            ..pull(checks)
        }),
    };
    let none = Some(Outcome::None);
    assert_eq!(
        again(&found("Open", Some(Outcome::Pending)), false),
        Some(ACTIVE)
    );
    assert_eq!(again(&found("Open", none), true), Some(ACTIVE));
    assert_eq!(again(&found("Open", none), false), Some(BACKGROUND));
    assert_eq!(
        again(&found("Draft", Some(Outcome::Passing)), true),
        Some(BACKGROUND)
    );
    assert_eq!(again(&found("Merged", None), true), None);
    let mut foreign = found("Open", Some(Outcome::Pending));
    foreign.own = false;
    assert_eq!(again(&foreign, true), None);
    assert_eq!(again(&Found::default(), true), Some(BACKGROUND));
    // A card is read again however its item stands, and from any repository.
    assert_eq!(card_age(&foreign), ACTIVE);
    assert_eq!(card_age(&Found::default()), ACTIVE);
    assert_eq!(card_age(&found("Merged", None)), BACKGROUND);
}

/// A window on one chat, whose turn has `steps` and ends with `reply`.
fn chat(
    root: &Path,
    steps: &[Step],
    reply: &str,
) -> std::io::Result<Harness<'static, crate::Desktop>> {
    use crate::tabs::{Tab, Tabs};
    use ruca_sessions::{Uuid, chat::Provider};
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let id = app.sessions.chats()?.create(&path, Provider::Codex)?;
    let db = app.store.profile_dir().join("sessions/chats.sqlite3");
    let steps = serde_json::to_string(steps)?;
    rusqlite::Connection::open(db)
        .and_then(|db| {
            db.execute(
                "INSERT INTO turns(chat,session,state,prompt,answer,created,steps,finished)
                 VALUES(?,?,'completed','Ship it',?,1,?,2)",
                [
                    id.to_string(),
                    Uuid::new_v4().to_string(),
                    reply.into(),
                    steps,
                ],
            )
        })
        .unwrap();
    let tabs = Tabs::new(vec![Tab::Conversation(id, "Answer".into())], 0);
    app.benches.insert(path, tabs);
    h.set_size(vec2(1000.0, 700.0));
    Ok(h)
}

#[test]
fn a_chat_shows_the_line_under_the_turn_that_opened_the_pull_request() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = chat(
        temp.path(),
        &[step(&[URL])],
        &format!("See [the fix]({URL})."),
    )?;
    install(&h.ctx, answer);
    wait_for(&mut h, "Opened app#12");
    let answer = h.get_by_role_and_label(Role::Link, "the fix").rect();
    let line = h.get_by_label("Opened app#12").rect();
    assert!(line.top() > answer.bottom());
    Ok(())
}

/// Points at the link for longer than its card waits.
pub(in crate::chat) fn hover<T>(h: &mut Harness<'_, T>, name: &str) {
    let at = h.get_all_by_label(name).next().unwrap().rect().center();
    // From elsewhere, so that a card already shown starts again.
    for at in [egui::pos2(1.0, 1.0), at] {
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(60);
    }
}

#[test]
fn an_open_chat_reads_nothing_for_what_is_turned_off_and_shows_it_once_on() -> std::io::Result<()> {
    static READS: Mutex<Vec<u64>> = Mutex::new(vec![]);
    fn noted(cwd: &Path, link: &Link) -> Found {
        READS.lock().unwrap().push(link.number);
        answer(cwd, link)
    }
    let link = |n: u64| format!("https://github.com/acme/app/pull/{n}");
    let said = Step {
        action: super::super::steps::MESSAGE.into(),
        detail: Some(format!("See [the plan]({}).", link(21))),
        ..Step::default()
    };
    let reply = format!("See [the fix]({}).", link(22));
    let temp = tempfile::tempdir()?;
    let mut h = chat(temp.path(), &[said, step(&[URL])], &reply)?;
    install(&h.ctx, noted);
    let behavior = &mut h.state_mut().settings.chat_behavior;
    behavior.link_previews = false;
    behavior.opened_pulls = false;
    for _ in 0..1000 {
        h.run_steps(1);
        if h.query_by_label_contains("Worked").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.get_by_label_contains("Worked").click();
    h.run_steps(5);
    hover(&mut h, "the plan");
    hover(&mut h, "the fix");
    assert!(h.query_by_label_contains("Opened app").is_none());
    assert_eq!(*READS.lock().unwrap(), [0; 0]);

    // The line is read for itself, while pointing at its link still shows no card.
    h.state_mut().settings.chat_behavior.opened_pulls = true;
    wait_for(&mut h, "Opened app#12");
    hover(&mut h, "Opened app#12");
    assert!(h.query_by_label("acme/app").is_none());
    assert_eq!(*READS.lock().unwrap(), [12]);

    let behavior = &mut h.state_mut().settings.chat_behavior;
    behavior.link_previews = true;
    behavior.opened_pulls = false;
    h.run_steps(3);
    assert!(h.query_by_label_contains("Opened app").is_none());
    for name in ["the plan", "the fix"] {
        hover(&mut h, name);
        wait_for(&mut h, "Fix the build");
    }
    assert_eq!(*READS.lock().unwrap(), [12, 21, 22]);
    Ok(())
}
