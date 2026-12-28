//! What was read in the chats, and what was not, after Ruca was closed and opened again.
use super::*;

fn add(app: &Desktop, chat: Uuid, state: &str, created: u64, finished: Option<u64>) {
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,'more',?,?,?)",
        params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            state,
            created,
            finished
        ],
    )
    .unwrap();
}

fn unread(h: &Harness<'_, Desktop>, chats: &[Uuid]) -> Vec<bool> {
    let threads = h.state().threads();
    let of = |id: &Uuid| threads.iter().find(|t| t.key == ThreadKey::Chat(*id));
    chats.iter().map(|id| of(id).unwrap().unread).collect()
}

fn reopen(h: Harness<'_, Desktop>) -> io::Result<Harness<'static, Desktop>> {
    let ctx = h.ctx.clone();
    let mut app = h;
    app.state_mut().save_now(&ctx).unwrap();
    let store = app.state().store.clone();
    drop(app);
    let mut h = Harness::builder()
        .with_size(crate::egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
    crate::configure_style(&h.ctx);
    crate::job::calm::settle(&mut h);
    refresh(&mut h);
    Ok(h)
}

#[test]
fn what_was_read_and_what_was_not_outlasts_a_restart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let mut chats = vec![];
    for name in ["Read", "Unread", "Works", "Marked", "In front"] {
        chats.push(turn(app, &path, name)?);
    }
    let tabs = chats
        .iter()
        .map(|id| Tab::Conversation(*id, "Chat".into()))
        .collect();
    app.benches.insert(path.clone(), Tabs::new(tabs, 4));
    refresh(&mut h);
    assert_eq!(unread(&h, &chats), [false; 5]);
    let now = now_ms();
    add(h.state(), chats[1], "completed", now, Some(now));
    // Far ahead, so that no worker is looked for.
    add(h.state(), chats[2], "running", now + 3_600_000, None);
    let marks = [chats[3], chats[4]].map(ThreadKey::Chat);
    h.state_mut().mark_items(&marks, false);
    refresh(&mut h);
    assert_eq!(unread(&h, &chats), [false, true, false, true, true]);

    // It ends while Ruca is closed.
    let db =
        Connection::open(h.state().store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE turns SET state='completed',finished=? WHERE state='running'",
        [now],
    )
    .unwrap();
    let mut h = reopen(h)?;
    assert_eq!(unread(&h, &chats), [false, true, true, true, true]);
    // The next look changes nothing.
    refresh(&mut h);
    assert_eq!(unread(&h, &chats), [false, true, true, true, true]);
    assert_eq!(h.state().unread_threads(), 4);

    let all: Vec<_> = chats.iter().copied().map(ThreadKey::Chat).collect();
    h.state_mut().mark_items(&all, true);
    let mut h = reopen(h)?;
    assert_eq!(unread(&h, &chats), [false; 5]);
    // A closed chat leaves nothing behind.
    h.state_mut().close_tab(&path, 0);
    refresh(&mut h);
    let ctx = h.ctx.clone();
    let kept = h.state().snapshot(&ctx).chats_read;
    assert_eq!(kept.len(), 4);
    assert!(!kept.contains_key(&chats[0]));
    Ok(())
}

#[test]
fn a_chat_not_opened_in_this_run_keeps_what_was_read_in_it() -> io::Result<()> {
    use crate::state::{Saved, SavedTab, SavedTabs};
    let root = tempfile::tempdir()?;
    let [open, gone] = [(); 2].map(|()| Uuid::new_v4());
    let strip = SavedTabs {
        tabs: vec![SavedTab::Conversation(open, "Chat".into())],
        ..Default::default()
    };
    let saved = Saved {
        workspaces: BTreeMap::from([("/elsewhere".to_owned(), strip)]),
        chats_read: BTreeMap::from([(open, Some(3)), (gone, None)]),
        ..Default::default()
    };
    let store = crate::Store::new(root.path().join("state"));
    std::fs::create_dir_all(store.profile_dir())?;
    saved.store(store.profile_dir())?;
    let app = Desktop::new(store)?;
    let now = app.snapshot(&crate::egui::Context::default());
    assert_eq!(now.chats_read, BTreeMap::from([(open, Some(3))]));
    Ok(())
}

#[test]
fn a_clock_that_was_set_back_hides_no_answer() {
    let id = Uuid::new_v4();
    let mut feed = Feed {
        started: Started(0),
        ..Default::default()
    };
    // Read an hour from now, by the clock of before.
    feed.read_through.insert(id, now_ms() + 3_600_000);
    let snapshot = Snapshot {
        terminal: None,
        cwd: "work".into(),
        provider: "codex",
        turn: Some(2),
        state: "completed".into(),
        asking: false,
        created_ms: Some(1),
        finished_ms: Some(now_ms()),
    };
    feed.accept(vec![(id, "work".into(), snapshot)], None);
    assert!(feed.rows[&id].unseen);
}

#[test]
fn a_chat_that_is_gone_for_a_while_keeps_its_mark() {
    let [read, unread, marked] = [(); 3].map(|()| Uuid::new_v4());
    let before = BTreeMap::from([(read, Some(2)), (unread, Some(1)), (marked, None)]);
    let mut inbox = crate::activity::Inbox::after(&before);
    inbox.marked_unread.insert(ThreadKey::Chat(marked));
    let look = |id: Uuid| {
        let snapshot = Snapshot {
            terminal: None,
            cwd: "work".into(),
            provider: "codex",
            turn: Some(2),
            state: "completed".into(),
            asking: false,
            created_ms: Some(1),
            // Before Ruca was opened.
            finished_ms: Some(2),
        };
        (id, "work".into(), snapshot)
    };
    let all = || Vec::from([read, unread, marked].map(look));
    inbox.native.accept(all(), None);
    assert_eq!(inbox.chats_read(), before);
    // Its folder is on a disk that is not there.
    inbox.native.accept(vec![], None);
    assert_eq!(inbox.chats_read(), before);
    inbox.native.accept(all(), None);
    assert_eq!(inbox.chats_read(), before);
    let unseen = |id: Uuid| inbox.native.rows[&id].unseen;
    assert_eq!([read, unread].map(unseen), [false, true]);
}

#[test]
fn a_turn_without_an_end_has_the_time_it_was_written() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let chats = [turn(app, &path, "Cut off")?, turn(app, &path, "Works")?];
    add(app, chats[0], "interrupted", 5000, None);
    // Far ahead, so that no worker is looked for.
    let ahead = now_ms() + 3_600_000;
    add(app, chats[1], "running", ahead, None);
    let mut tabs = vec![Tab::Browser];
    tabs.extend(chats.map(|id| Tab::Conversation(id, "Chat".into())));
    app.benches.insert(path, Tabs::new(tabs, 0));
    refresh(&mut h);
    let threads = h.state().threads();
    let at = |id| threads.iter().find(|t| t.key == ThreadKey::Chat(id));
    let at = chats.map(|id| at(id).unwrap().at);
    assert_eq!(at, [Some(5000), Some(ahead)]);
    Ok(())
}
